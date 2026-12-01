package main

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/netip"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"sort"
	"strconv"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/net/tsaddr"
	"time"

	"github.com/arcships/rutis-network/discovery/mdns"
)

type advertisement struct {
	Type     string `json:"type"`
	Instance string `json:"instance"`
	Port     int    `json:"port"`
}
type discoveryRow struct {
	ID     string           `json:"id"`
	Name   string           `json:"name"`
	Config discoveryOptions `json:"config"`
}
type discoveryOptions struct {
	Interface string         `json:"interface"`
	Service   string         `json:"service,omitempty"`
	Browse    string         `json:"browse,omitempty"`
	Publish   *advertisement `json:"publish,omitempty"`
}
type goBinaries struct {
	Binaries []string `json:"binaries"`
}
type manifest[R any] struct {
	ID       string                `json:"id"`
	Runtimes map[string]goBinaries `json:"runtimes"`
	Rows     []R                   `json:"rows"`
}

const serviceType = "_dim-alpha._tcp"

func discovery(ctx context.Context, publish *advertisement, bound net.IP, out io.Writer) error {
	tmp, err := os.MkdirTemp("", "dim-mdns-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(tmp)
	ifaces, err := net.Interfaces()
	if err != nil {
		return err
	}
	rows := []discoveryRow{}
	for _, i := range ifaces {
		if i.Flags&(net.FlagUp|net.FlagMulticast) != net.FlagUp|net.FlagMulticast || i.Flags&(net.FlagLoopback|net.FlagPointToPoint) != 0 {
			continue
		}
		matches := false
		addresses, _ := i.Addrs()
		for _, a := range addresses {
			ip, _, err := net.ParseCIDR(a.String())
			if err == nil && (ip.IsGlobalUnicast() || ip.IsLinkLocalUnicast()) && (bound == nil || bound.IsUnspecified() || ip.Equal(bound)) {
				matches = true
				break
			}
		}
		if !matches {
			continue
		}
		opts := discoveryOptions{Interface: i.Name, Publish: publish}
		id := "lan-" + strconv.Itoa(i.Index)
		if publish == nil {
			opts.Browse = serviceType
			opts.Service = id
		}
		rows = append(rows, discoveryRow{id, "go:discover-mdns", opts})
	}
	if len(rows) == 0 {
		if publish == nil {
			return json.NewEncoder(out).Encode([]mdns.Candidate{})
		}
		return nil
	}
	file := filepath.Join(tmp, "rutis.json")
	if err = save(file, manifest[discoveryRow]{"dim-discovery", map[string]goBinaries{"go": {[]string{sibling("dim-sharing")}}}, rows}); err != nil {
		return err
	}
	mode := "announce"
	if publish == nil {
		mode = "discover"
	}
	args := []string{mode, file}
	if publish == nil {
		for _, row := range rows {
			args = append(args, row.Config.Service)
		}
	}
	cmd := exec.CommandContext(ctx, sibling("dim-terminal-transport"), args...)
	cmd.Stdout = out
	cmd.Stderr = os.Stderr
	cmd.Dir = tmp
	input, err := cmd.StdinPipe()
	if err != nil {
		return err
	}
	defer input.Close()
	cmd.Cancel = input.Close
	cmd.WaitDelay = 3 * time.Second
	return cmd.Run()
}
func advertise(ctx context.Context, name string, bound *net.TCPAddr) {
	for ctx.Err() == nil {
		if err := discovery(ctx, &advertisement{serviceType, name, bound.Port}, bound.IP, io.Discard); err != nil && ctx.Err() == nil {
			fmt.Fprintln(os.Stderr, "LAN announcement unavailable:", err)
		}
		select {
		case <-ctx.Done():
			return
		case <-time.After(15 * time.Second):
		}
	}
}

type device struct {
	Name     string  `json:"name"`
	Routes   []route `json:"routes"`
	Verified bool    `json:"verified"`
	Identity string  `json:"identity,omitempty"`
}

func savedDevices(k known) []device {
	devices := []device{}
	for pin, saved := range k.Devices {
		d := device{Name: saved.Name, Identity: pin, Verified: true}
		for _, r := range saved.Routes {
			if r.supported() {
				d.Routes = append(d.Routes, r)
			}
		}
		if len(d.Routes) > 0 {
			devices = append(devices, d)
		}
	}
	sort.Slice(devices, func(i, j int) bool {
		if devices[i].Name == devices[j].Name {
			return devices[i].Routes[0].address() < devices[j].Routes[0].address()
		}
		return devices[i].Name < devices[j].Name
	})
	return devices
}

type pickerResult struct {
	Devices   []device `json:"devices"`
	Tailscale bool     `json:"tailscale"`
}

func listDevices(ctx context.Context, dir string, discover, picker bool) error {
	k, err := readKnown(dir)
	if err != nil {
		return err
	}
	st, err := readSettings(dir)
	if err != nil {
		return err
	}
	tailnet := clientTailnetStatus(ctx, dir, st.Tailnet.Node)
	devices := savedDevices(k)
	if tailnet == nil {
		for i := range devices {
			devices[i].Routes = slices.DeleteFunc(devices[i].Routes, func(r route) bool { return r.Type == "tailscale" })
		}
		devices = slices.DeleteFunc(devices, func(d device) bool { return len(d.Routes) == 0 })
	}
	if discover {
		devices, err = browse(ctx, devices, tailnet)
		if err != nil {
			return err
		}
	}
	if picker {
		return json.NewEncoder(os.Stdout).Encode(pickerResult{devices, tailnet != nil})
	}
	return json.NewEncoder(os.Stdout).Encode(devices)
}

func browse(ctx context.Context, devices []device, tailnet *ipnstate.Status) ([]device, error) {
	var observed bytes.Buffer
	window, cancel := context.WithTimeout(ctx, 12*time.Second)
	defer cancel()
	err := discovery(window, nil, nil, &observed)
	if err != nil {
		fmt.Fprintln(os.Stderr, "LAN discovery unavailable:", err)
	}
	var candidates []mdns.Candidate
	if err == nil {
		if err = json.Unmarshal(observed.Bytes(), &candidates); err != nil {
			return nil, err
		}
	}
	seen := make(map[route]bool)
	for _, d := range devices {
		for _, endpoint := range d.Routes {
			seen[endpoint] = true
		}
	}
	for _, c := range candidates {
		if !validName(c.Instance) {
			continue
		}
		candidate := device{Name: c.Instance}
		for _, address := range c.Addresses {
			ip, err := netip.ParseAddr(address)
			if err != nil || tsaddr.IsTailscaleIP(ip.Unmap()) {
				continue
			}
			if ip.IsLinkLocalUnicast() && ip.Is6() {
				address += "%" + c.Interface
			}
			endpoint := route{"lan", net.JoinHostPort(address, strconv.Itoa(int(c.Port)))}
			if !seen[endpoint] {
				seen[endpoint] = true
				candidate.Routes = append(candidate.Routes, endpoint)
			}
		}
		if len(candidate.Routes) > 0 {
			devices = append(devices, candidate)
		}
	}
	if tailnet != nil {
		for _, candidate := range tailnetCandidates(tailnet) {
			if !seen[candidate.Routes[0]] {
				devices = append(devices, candidate)
			}
		}
	}
	return devices, nil
}
