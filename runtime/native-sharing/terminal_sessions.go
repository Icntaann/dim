package main

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"time"

	"github.com/arcships/rutis-network/link/tcp"
	"github.com/arcships/rutis/go/rutis"
)

type terminalSessionConfig struct {
	Link             string    `json:"link,omitempty"`
	ClientDir        string    `json:"-"`
	TailnetNode      string    `json:"-"`
	TLS              *tlsFiles `json:"tls,omitempty"`
	Ready            string    `json:"ready,omitempty"`
	Endpoint         string    `json:"endpoint"`
	SettingsDir      string    `json:"settingsDir,omitempty"`
	WorkingDirectory string    `json:"workingDirectory,omitempty"`
	Generation       string    `json:"generation,omitempty"`
}

type tlsMaterial struct {
	CA   []byte `json:"ca"`
	Cert []byte `json:"cert"`
	Key  []byte `json:"key"`
}

type listenerCredentials struct {
	settingsDir string
	generation  string
	material    tlsMaterial
}

func (c *listenerCredentials) Acquire(_ context.Context, role string) (tlsMaterial, error) {
	if role != "listen" {
		return tlsMaterial{}, errors.New("listener credentials require the listen role")
	}
	st, err := readSettings(c.settingsDir)
	if err != nil {
		return tlsMaterial{}, err
	}
	if reason := st.admissionError(c.generation); reason != "" {
		return tlsMaterial{}, errors.New(reason)
	}
	return c.material, nil
}

type terminalSessions struct {
	row    *rutis.Ctx
	config terminalSessionConfig
}

var terminalSessionRow = rutis.Define(rutis.Plugin[terminalSessionConfig]{
	Name:     "dim-terminal-sessions",
	Provides: rutis.Provides{"rutis/sessions": rutis.MethodsOf[*terminalSessions](), "lanCredentials": rutis.MethodsOf[*listenerCredentials]()},
	Apply: func(row *rutis.Ctx, cfg terminalSessionConfig) error {
		if cfg.Endpoint == "" || (cfg.SettingsDir == "") == (cfg.Ready == "") {
			return errors.New("terminal sessions require a local endpoint and one sharing role")
		}
		if cfg.TLS != nil {
			creds := &listenerCredentials{settingsDir: cfg.SettingsDir, generation: cfg.Generation}
			var err error
			if creds.material.CA, err = os.ReadFile(cfg.TLS.CA); err != nil {
				return err
			}
			if creds.material.Cert, err = os.ReadFile(cfg.TLS.Cert); err != nil {
				return err
			}
			if creds.material.Key, err = os.ReadFile(cfg.TLS.Key); err != nil {
				return err
			}
			row.Provide("lanCredentials", creds)
		}
		row.Provide("rutis/sessions", &terminalSessions{row, cfg})
		return nil
	},
})

func (s *terminalSessions) Open(_ context.Context, far tcp.Far) (tcp.Near, error) {
	cfg := s.config
	ctx, cancel := context.WithCancel(s.row)
	var deliver func(context.Context, []byte) error
	if cfg.SettingsDir != "" {
		st, err := readSettings(cfg.SettingsDir)
		if err != nil {
			cancel()
			return tcp.Near{}, err
		}
		decision := terminalAdmission{Error: st.admissionError(cfg.Generation)}
		if decision.Error == "" {
			decision.Target = &targetInfo{Name: st.Name, WorkingDirectory: cfg.WorkingDirectory, Link: cfg.Link}
		}
		info, err := json.Marshal(decision)
		if err == nil {
			err = far.Send(info)
		}
		if err == nil && decision.Error != "" {
			err = errors.New(decision.Error)
		}
		if err == nil {
			deliver, err = s.startPeer(ctx, cancel, far, "serve", cfg.Endpoint)
		}
		if err != nil {
			cancel()
			return tcp.Near{}, err
		}
	}
	return tcp.Near{Receive: func(receiving context.Context, frame []byte) error {
		if deliver != nil {
			return deliver(receiving, frame)
		}
		var decision terminalAdmission
		if err := json.Unmarshal(frame, &decision); err != nil {
			return err
		}
		if decision.Error == "" && (decision.Target == nil || !validName(decision.Target.Name) || decision.Target.WorkingDirectory == "") {
			return errors.New("invalid target information")
		}
		if err := save(filepath.Join(filepath.Dir(cfg.Ready), "target.json"), decision); err != nil {
			return err
		}
		if decision.Error != "" {
			return errors.New(decision.Error)
		}
		var err error
		deliver, err = s.startPeer(ctx, cancel, far, "connect", cfg.Endpoint, cfg.Ready)
		return err
	}, End: func(context.Context, tcp.CloseReason) error { cancel(); return nil }}, nil
}

func (s *terminalSessions) startPeer(ctx context.Context, cancel context.CancelFunc, far tcp.Far, args ...string) (func(context.Context, []byte) error, error) {
	cmd := exec.CommandContext(ctx, sibling("dim-terminal-transport"), args...)
	cmd.Stderr = os.Stderr
	input, err := cmd.StdinPipe()
	if err != nil {
		return nil, err
	}
	output, err := cmd.StdoutPipe()
	if err != nil {
		input.Close()
		return nil, err
	}
	if err = cmd.Start(); err != nil {
		input.Close()
		output.Close()
		return nil, err
	}
	s.row.Go(func(context.Context) error {
		scanner := bufio.NewScanner(output)
		scanner.Buffer(make([]byte, 8192), maxFrame+1)
		for scanner.Scan() {
			if err := far.Send(scanner.Bytes()); err != nil {
				break
			}
		}
		cancel()
		input.Close()
		output.Close()
		far.Close(tcp.CloseReason{Kind: "done"})
		_ = cmd.Wait()
		return nil
	})
	return func(_ context.Context, frame []byte) error {
		if bytes.IndexByte(frame, '\n') >= 0 {
			return errors.New("invalid rutis frame")
		}
		timeout := time.AfterFunc(10*time.Second, cancel)
		_, err := input.Write(append(frame, '\n'))
		timeout.Stop()
		return err
	}, nil
}

const maxFrame = 16 << 20

type targetInfo struct {
	Link             string `json:"link,omitempty"`
	Name             string `json:"name"`
	WorkingDirectory string `json:"workingDirectory"`
}

type terminalAdmission struct {
	Target *targetInfo `json:"target,omitempty"`
	Error  string      `json:"error,omitempty"`
}
