package main

import (
	"context"
	"crypto/ed25519"
	"crypto/subtle"
	"crypto/tls"
	"errors"
	"io"
	"net"
	"path/filepath"
	"sync/atomic"
	"time"

	"github.com/arcships/rutis-network/link/tcp"
	"github.com/arcships/rutis/go/rutis"
)

type tailnetSessionConfig struct {
	Terminal terminalSessionConfig `json:"terminal"`
	Token    *credential           `json:"token,omitempty"`
}

type tailnetSessions struct {
	terminal terminalSessions
	tls      *tls.Config
	token    *credential
	dialed   atomic.Bool
	ended    chan struct{}
}

type tailnetSessionEnd struct{ done <-chan struct{} }

func (e *tailnetSessionEnd) Wait(ctx context.Context) error {
	select {
	case <-e.done:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	}
}

var tailnetSessionRow = rutis.Define(rutis.Plugin[tailnetSessionConfig]{
	Name:     "dim-tailnet-sessions",
	Provides: rutis.Provides{"rutis/sessions": rutis.MethodsOf[*tailnetSessions](), "tailnetSession": rutis.MethodsOf[*tailnetSessionEnd]()},
	Apply: func(row *rutis.Ctx, cfg tailnetSessionConfig) error {
		s := &tailnetSessions{terminal: terminalSessions{row, cfg.Terminal}, token: cfg.Token, ended: make(chan struct{}), tls: &tls.Config{MinVersion: tls.VersionTLS13, NextProtos: []string{"dim-tailnet/1"}, SessionTicketsDisabled: true}}
		if cfg.Token == nil {
			st, err := readSettings(cfg.Terminal.SettingsDir)
			if err != nil {
				return err
			}
			cert, err := st.Identity.certificate()
			if err != nil {
				return err
			}
			s.tls.Certificates = []tls.Certificate{cert}
		} else {
			s.tls.InsecureSkipVerify = true
			s.tls.VerifyConnection = func(state tls.ConnectionState) error {
				if len(state.PeerCertificates) != 1 {
					return errPinMismatch
				}
				key, ok := state.PeerCertificates[0].PublicKey.(ed25519.PublicKey)
				if !ok || subtle.ConstantTimeCompare(fingerprint(key), cfg.Token.pin) != 1 {
					return errPinMismatch
				}
				return nil
			}
		}
		row.Provide("tailnetSession", &tailnetSessionEnd{s.ended})
		row.Provide("rutis/sessions", s)
		return nil
	},
})

func (s *tailnetSessions) Open(_ context.Context, far tcp.Far) (tcp.Near, error) {
	if s.token != nil && !s.dialed.CompareAndSwap(false, true) {
		return tcp.Near{}, net.ErrClosed
	}
	raw, bridge := net.Pipe()
	ctx, cancel := context.WithCancel(s.terminal.row)
	stop := context.AfterFunc(ctx, func() { raw.Close(); bridge.Close() })
	s.terminal.row.Go(func(context.Context) error {
		defer bridge.Close()
		buf := make([]byte, 32<<10)
		for {
			n, err := bridge.Read(buf)
			if err != nil || far.Send(buf[:n]) != nil {
				return nil
			}
		}
	})
	s.terminal.row.Go(func(context.Context) error {
		defer func() {
			cancel()
			stop()
			raw.Close()
			bridge.Close()
			far.Close(tcp.CloseReason{Kind: "done"})
			if s.token != nil {
				close(s.ended)
			}
		}()
		conn, err := s.admit(ctx, raw)
		if err != nil {
			if s.token != nil {
				reason := err.Error()
				if errors.Is(err, errPinMismatch) {
					reason = "pin-mismatch"
				}
				if e := save(filepath.Join(filepath.Dir(s.terminal.config.Ready), "target.json"), terminalAdmission{Error: reason}); e != nil {
					return e
				}
			}
			return nil
		}
		done, err := tcp.OpenManaged(ctx, s.terminal.row, conn, tcp.Sessions{Open: s.terminal.Open})
		if err == nil {
			<-done
		}
		return nil
	})
	return tcp.Near{Receive: func(_ context.Context, frame []byte) error { _, err := bridge.Write(frame); return err }, End: func(context.Context, tcp.CloseReason) error { cancel(); return nil }}, nil
}

func (s *tailnetSessions) admit(ctx context.Context, raw net.Conn) (net.Conn, error) {
	if err := raw.SetDeadline(time.Now().Add(10 * time.Second)); err != nil {
		return nil, err
	}
	var conn *tls.Conn
	if s.token == nil {
		conn = tls.Server(raw, s.tls)
	} else {
		conn = tls.Client(raw, s.tls)
	}
	if err := conn.HandshakeContext(ctx); err != nil {
		return nil, err
	}
	if conn.ConnectionState().NegotiatedProtocol != "dim-tailnet/1" {
		return nil, errors.New("incompatible tailnet terminal")
	}
	if s.token == nil {
		var proof [secretSize]byte
		if _, err := io.ReadFull(conn, proof[:]); err != nil {
			return nil, err
		}
		st, err := readSettings(s.terminal.config.SettingsDir)
		if err != nil {
			return nil, err
		}
		code := byte(1)
		switch {
		case !st.Enabled:
			code = 2
		case st.Identity.generation() != s.terminal.config.Generation:
			code = 3
		case subtle.ConstantTimeCompare(st.Identity.Secret, proof[:]) != 1:
			code = 4
		}
		if _, err := conn.Write([]byte{code}); err != nil {
			return nil, err
		}
		if code != 1 {
			return nil, errCredential
		}
	} else {
		if _, err := conn.Write(s.token.secret); err != nil {
			return nil, err
		}
		var ack [1]byte
		if _, err := io.ReadFull(conn, ack[:]); err != nil {
			return nil, err
		}
		switch ack[0] {
		case 1:
		case 2:
			return nil, errors.New("sharing-disabled")
		case 3:
			return nil, errors.New("revoked")
		case 4:
			return nil, errors.New("admission-denied")
		default:
			return nil, errors.New("admission-malformed")
		}
	}
	return conn, raw.SetDeadline(time.Time{})
}
