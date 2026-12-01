package main

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"sync"
	"time"

	"github.com/arcships/rutis-network/link/tcp"
	"github.com/arcships/rutis/go/rutis"
)

type registrationConfig struct {
	Issuer      []byte `json:"issuer,omitempty"`
	SettingsDir string `json:"settingsDir,omitempty"`
	Generation  string `json:"generation,omitempty"`
	Port        int    `json:"port,omitempty"`
	ServerCert  []byte `json:"serverCert,omitempty"`
	ExchangeDir string `json:"exchangeDir,omitempty"`
}

func (i identity) generation() string {
	sum := sha256.Sum256(i.Secret)
	return hex.EncodeToString(sum[:])
}

type registrationSessions struct {
	row     context.Context
	cfg     registrationConfig
	mu      sync.Mutex
	pending map[*registrationPeer]struct{}
	retired string
}

type registrationPeer struct {
	far      tcp.Far
	mu       sync.Mutex
	finished bool
	settled  chan struct{}
}

type admissionDecision struct {
	Outcome string `json:"decision"`
}

func (p *registrationPeer) decide(reason string) error {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.finished {
		return nil
	}
	p.finished = true
	if reason == "" {
		reason = "admitted"
	}
	wire, err := json.Marshal(admissionDecision{reason})
	if err != nil {
		return err
	}
	return p.far.Send(wire)
}

type registrationControl struct{ sessions *registrationSessions }

func (c *registrationControl) Finish(ctx context.Context) error {
	s := c.sessions
	if s.cfg.ExchangeDir != "" {
		s.mu.Lock()
		var peer *registrationPeer
		for p := range s.pending {
			peer = p
		}
		s.mu.Unlock()
		if peer == nil {
			return nil
		}
		select {
		case <-peer.settled:
			return nil
		default:
		}
		wire, err := json.Marshal(enrollmentRequest{Operation: "confirm"})
		if err != nil {
			return err
		}
		if err := peer.far.Send(wire); err != nil {
			return err
		}
		select {
		case <-peer.settled:
			return nil
		case <-ctx.Done():
			return ctx.Err()
		}
	}
	st, err := readSettings(s.cfg.SettingsDir)
	if err != nil {
		return err
	}
	reason := st.admissionError(s.cfg.Generation)
	if reason == "" {
		return nil
	}
	s.mu.Lock()
	s.retired = reason
	var sends sync.WaitGroup
	for p := range s.pending {
		sends.Go(func() { _ = p.decide(reason) })
	}
	s.mu.Unlock()
	sends.Wait()
	return nil
}

var registrationRow = rutis.Define(rutis.Plugin[registrationConfig]{
	Name:     "dim-lan-registration",
	Provides: rutis.Provides{"rutis/sessions": rutis.MethodsOf[*registrationSessions](), "lanRegistration": rutis.MethodsOf[*registrationControl]()},
	Apply: func(row *rutis.Ctx, cfg registrationConfig) error {
		if (cfg.ExchangeDir == "") == (cfg.SettingsDir == "") {
			return errors.New("registration requires one sharing role")
		}
		s := &registrationSessions{row: row, cfg: cfg, pending: make(map[*registrationPeer]struct{})}
		row.Provide("rutis/sessions", s)
		row.Provide("lanRegistration", &registrationControl{s})
		return nil
	},
})

func (s *registrationSessions) Open(_ context.Context, far tcp.Far) (tcp.Near, error) {
	cfg := s.cfg
	var outbound []byte
	if cfg.ExchangeDir != "" {
		var request enrollmentRequest
		file := filepath.Join(cfg.ExchangeDir, "request.json")
		if err := load(file, &request); err != nil {
			return tcp.Near{}, err
		}
		if err := os.Remove(file); err != nil {
			return tcp.Near{}, err
		}
		var err error
		outbound, err = json.Marshal(request)
		if err != nil {
			return tcp.Near{}, err
		}
	}
	peer := &registrationPeer{far: far, settled: make(chan struct{})}
	lifetime, cancel := context.WithCancel(s.row)
	timer := time.AfterFunc(10*time.Second, cancel)
	forget := func() { s.mu.Lock(); delete(s.pending, peer); s.mu.Unlock() }
	stop := context.AfterFunc(lifetime, func() { forget(); far.Close(tcp.CloseReason{Kind: "timeout"}) })
	release := func() { timer.Stop(); stop(); cancel(); forget() }
	track := func() string {
		s.mu.Lock()
		defer s.mu.Unlock()
		if lifetime.Err() != nil {
			return "admission-timeout"
		}
		if s.retired == "" {
			s.pending[peer] = struct{}{}
			timer.Reset(lanConnectTimeout)
		}
		return s.retired
	}
	if outbound != nil {
		if err := far.Send(outbound); err != nil {
			release()
			return tcp.Near{}, err
		}
	}
	received, admitted := false, false
	return tcp.Near{Receive: func(_ context.Context, frame []byte) error {
		if len(frame) > 8192 {
			return errors.New("admission-malformed")
		}
		if received {
			if !admitted {
				return errors.New("admission-malformed")
			}
			if cfg.ExchangeDir != "" {
				var decision admissionDecision
				if err := json.Unmarshal(frame, &decision); err != nil {
					return err
				}
				switch decision.Outcome {
				case "admitted", "sharing-disabled", "revoked":
				default:
					return errors.New("admission-malformed")
				}
				select {
				case <-peer.settled:
					return errors.New("admission-malformed")
				default:
				}
				if err := save(filepath.Join(cfg.ExchangeDir, "handoff.json"), decision); err != nil {
					return err
				}
				close(peer.settled)
				return nil
			}
			var request enrollmentRequest
			if json.Unmarshal(frame, &request) != nil || request.Operation != "confirm" {
				return errors.New("admission-malformed")
			}
			st, err := readSettings(cfg.SettingsDir)
			if err != nil {
				return err
			}
			return peer.decide(st.admissionError(cfg.Generation))
		}
		received = true
		if cfg.ExchangeDir != "" {
			var reply enrollmentReply
			if err := json.Unmarshal(frame, &reply); err != nil {
				return err
			}
			if reply.Error == "" {
				reply.Error = track()
			}
			admitted = reply.Error == ""
			return save(filepath.Join(cfg.ExchangeDir, "reply.json"), reply)
		}
		var request enrollmentRequest
		var reply enrollmentReply
		st, err := readSettings(cfg.SettingsDir)
		if err != nil {
			return err
		}
		reply.Error = st.admissionError(cfg.Generation)
		switch {
		case reply.Error != "":
		case json.Unmarshal(frame, &request) != nil:
			reply.Error = "admission-malformed"
		case request.Operation == "locate" && len(request.CSR) == 0 && len(request.Secret) == 0:
		case request.Operation == "enroll":
			reply, err = st.Identity.enroll(request, cfg.Issuer)
			if err != nil {
				return err
			}
		default:
			reply.Error = "admission-malformed"
		}
		peer.mu.Lock()
		defer peer.mu.Unlock()
		if reply.Error == "" {
			reply.Error = track()
		}
		admitted = reply.Error == ""
		if admitted {
			reply.Port = cfg.Port
			reply.ServerCert = cfg.ServerCert
			reply.Issuer = cfg.Issuer
		}
		wire, err := json.Marshal(reply)
		if err != nil {
			return err
		}
		return far.Send(wire)
	}, End: func(context.Context, tcp.CloseReason) error { release(); return nil }}, nil
}
