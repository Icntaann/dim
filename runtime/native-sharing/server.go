package main

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"sync"
	"time"

	"github.com/fsnotify/fsnotify"
	"github.com/gofrs/flock"
)

type status struct {
	Name      string           `json:"name"`
	Enabled   bool             `json:"enabled"`
	Token     string           `json:"token,omitempty"`
	Addresses []string         `json:"addresses"`
	Revision  uint64           `json:"revision"`
	Error     string           `json:"error,omitempty"`
	Types     []linkTypeStatus `json:"types"`
}

type lanPorts struct {
	Port         int `json:"port"`
	TerminalPort int `json:"terminalPort"`
}
type linkTypeStatus struct {
	Config *lanPorts `json:"config,omitempty"`
	ID     string    `json:"id"`
	State  string    `json:"state"`
	Routes []string  `json:"routes"`
	Error  string    `json:"error,omitempty"`
}

func addresses(bound *net.TCPAddr) []string {
	if !bound.IP.IsUnspecified() {
		return []string{bound.String()}
	}
	result := []string{}
	ifaces, _ := net.Interfaces()
	for _, i := range ifaces {
		if i.Flags&net.FlagUp == 0 || i.Flags&net.FlagLoopback != 0 {
			continue
		}
		addrs, _ := i.Addrs()
		for _, a := range addrs {
			ip, _, err := net.ParseCIDR(a.String())
			if err == nil && ip.IsGlobalUnicast() {
				result = append(result, net.JoinHostPort(ip.String(), strconv.Itoa(bound.Port)))
			}
		}
	}
	return result
}
func sharing(ctx context.Context, dir, endpoint string) error {
	owner := flock.New(filepath.Join(dir, "serving.lock"))
	ok, err := owner.TryLock()
	if err != nil {
		return err
	}
	if !ok {
		return errors.New("sharing supervisor already running")
	}
	defer owner.Unlock()
	runtimeDir := filepath.Join(dir, "lan-runtime")
	if err = os.RemoveAll(runtimeDir); err != nil {
		return err
	}
	if err = os.Mkdir(runtimeDir, 0700); err != nil {
		return err
	}
	defer os.RemoveAll(runtimeDir)
	statusFile := filepath.Join(dir, "listener.json")
	defer os.Remove(statusFile)
	watcher, err := fsnotify.NewWatcher()
	if err != nil {
		return err
	}
	defer watcher.Close()
	if err = watcher.Add(dir); err != nil {
		return err
	}
	var stopAnnouncing func()
	var announcements sync.WaitGroup
	var listener *lanListener
	stopAnnouncement := func() {
		if stopAnnouncing != nil {
			stopAnnouncing()
			stopAnnouncing = nil
		}
	}
	stop := func() {
		if listener != nil {
			listener.close()
			listener = nil
		}
		stopAnnouncement()
	}
	defer stop()
	var applied settings
	var previous status
	refresh := time.NewTicker(15 * time.Second)
	defer refresh.Stop()
	for {
		s, err := readSettings(dir)
		if err != nil {
			return err
		}
		st := status{Name: s.Name, Enabled: s.Enabled, Revision: s.Revision, Addresses: []string{}}
		listen := os.Getenv("DIMCODE_SHARING_LISTEN")
		if listen == "" {
			listen = ":7443"
		}
		terminalPort := 0
		if listener != nil {
			terminalPort = listener.terminalPort
			listen = listener.entry.bound
		}
		if !s.Enabled || !bytes.Equal(applied.Identity.Secret, s.Identity.Secret) {
			stop()
		}
		if s.Enabled && listener == nil {
			cwd, err := os.Getwd()
			if err != nil {
				return err
			}
			listener, err = listenLAN(ctx, runtimeDir, listen, terminalPort, terminalSessionConfig{Endpoint: endpoint, SettingsDir: dir, WorkingDirectory: cwd}, s.Identity)
			if err != nil {
				st.Error = err.Error()
			}
		}
		if listener != nil {
			bound, err := net.ResolveTCPAddr("tcp", listener.entry.bound)
			if err != nil {
				return err
			}
			st.Addresses = addresses(bound)
			st.Types = []linkTypeStatus{{ID: "lan", State: "ready", Routes: st.Addresses, Config: &lanPorts{bound.Port, listener.terminalPort}}}
			if stopAnnouncing == nil || applied.Name != s.Name || !slices.Equal(st.Addresses, previous.Addresses) {
				stopAnnouncement()
				generation, cancel := context.WithCancel(ctx)
				stopAnnouncing = func() { cancel(); announcements.Wait() }
				announcements.Go(func() { advertise(generation, s.Name, bound) })
			}
		}
		if previous.Name == "" || previous.Revision != st.Revision || !slices.Equal(st.Addresses, previous.Addresses) || previous.Error != st.Error {
			if err = save(statusFile, st); err != nil {
				return err
			}
		}
		applied = s
		previous = st
		var exited, businessExited <-chan struct{}
		if listener != nil {
			exited, businessExited = listener.entry.done, listener.terminal.done
		}
	waiting:
		for {
			select {
			case <-ctx.Done():
				return nil
			case <-exited:
			case <-businessExited:
			case err := <-watcher.Errors:
				return err
			case event := <-watcher.Events:
				if filepath.Base(event.Name) == "sharing.json" {
					break waiting
				}
				continue
			case <-refresh.C:
				if s.Enabled {
					break waiting
				}
				continue
			}
			st.Addresses = []string{}
			st.Error = "LAN listener stopped"
			st.Types = nil
			if err := save(statusFile, st); err != nil {
				return err
			}
			previous = st
			stop()
			break waiting
		}
	}

}
func localStatus(dir string, s settings, wait bool) (status, error) {
	st := status{Name: s.Name, Enabled: s.Enabled, Revision: s.Revision, Addresses: []string{}}
	deadline := time.Now().Add(15 * time.Second)
	for {
		var live status
		err := load(filepath.Join(dir, "listener.json"), &live)
		applied := err == nil && live.Revision == s.Revision
		if applied || wait && !s.Enabled {
			lock := flock.New(filepath.Join(dir, "serving.lock"))
			free, err := lock.TryLock()
			if err != nil {
				return st, err
			}
			if free {
				lock.Unlock()
				if !s.Enabled {
					break
				}
			} else if applied {
				st = live
				break
			}
		}
		if !wait || time.Now().After(deadline) {
			if s.Enabled || wait {
				st.Error = "sharing supervisor is unavailable"
			}
			break
		}
		time.Sleep(40 * time.Millisecond)
	}
	if s.Enabled && len(s.Identity.Secret) > 0 {
		st.Token = s.Identity.token()
	}
	if st.Types == nil {
		st.Types = []linkTypeStatus{}
	}
	if s.Enabled && len(st.Types) == 0 {
		state := "ready"
		if st.Error != "" {
			state = "unavailable"
		}
		st.Types = append(st.Types, linkTypeStatus{ID: "lan", State: state, Routes: st.Addresses, Error: st.Error})
	}
	if st.Error != "" && wait {
		return st, fmt.Errorf("%s", st.Error)
	}
	return st, nil
}
