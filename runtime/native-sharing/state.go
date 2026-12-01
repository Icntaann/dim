package main

import (
	"crypto/ed25519"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"unicode"
	"unicode/utf8"

	"github.com/gofrs/flock"
)

type settings struct {
	Version  int             `json:"version"`
	Grant    *pairingCode    `json:"pairing,omitempty"`
	Tailnet  tailnetSettings `json:"tailscale,omitzero"`
	Name     string          `json:"name"`
	Enabled  bool            `json:"enabled"`
	Identity identity        `json:"identity"`
	Revision uint64          `json:"revision"`
}

func (s settings) admissionError(generation string) string {
	if !s.Enabled {
		return "sharing-disabled"
	}
	if s.Identity.generation() != generation {
		return "revoked"
	}
	return ""
}

func load(path string, dst any) error {
	info, err := os.Lstat(path)
	if err != nil {
		return err
	}
	if !info.Mode().IsRegular() || (runtime.GOOS != "windows" && info.Mode().Perm()&0077 != 0) {
		return errors.New("sharing data must be a private regular file")
	}
	data, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	return json.Unmarshal(data, dst)
}
func save(path string, data any) error {
	return writeJSON(path, data, os.Rename)
}

func writeJSON(path string, data any, replace func(string, string) error) error {
	f, err := os.CreateTemp(filepath.Dir(path), ".sharing-*")
	if err != nil {
		return err
	}
	defer os.Remove(f.Name())
	err = json.NewEncoder(f).Encode(data)
	if err == nil {
		err = f.Sync()
	}
	ce := f.Close()
	if err != nil {
		return err
	}
	if ce != nil {
		return ce
	}
	return replace(f.Name(), path)
}
func storedSettings(dir string) (settings, error) {
	var s settings
	err := load(filepath.Join(dir, "sharing.json"), &s)
	if errors.Is(err, os.ErrNotExist) {
		s.Version = 2
		s.Name, err = os.Hostname()
		if err == nil && !validName(s.Name) {
			s.Name = strings.SplitN(s.Name, ".", 2)[0]
			if !validName(s.Name) {
				s.Name = "Dim"
			}
		}
		return s, err
	}
	if err == nil && (len(s.Identity.Seed) != ed25519.SeedSize || len(s.Identity.Secret) != secretSize) {
		err = errCredential
	}
	return s, err
}
func readSettings(dir string) (settings, error) {
	return editSettings(dir, nil)
}

func editSettings(dir string, edit func(*settings) error) (settings, error) {
	lock := flock.New(filepath.Join(dir, "settings.lock"))
	if err := lock.Lock(); err != nil {
		return settings{}, err
	}
	defer lock.Unlock()
	s, err := storedSettings(dir)
	if err != nil {
		return s, err
	}
	switch s.Version {
	case 0:
		s.Grant = nil
		s.Identity.Secret, err = randomBytes(secretSize)
		if err != nil {
			return s, err
		}
		s.Version = 2
		s.Revision++
	case 2:
		if edit == nil {
			return s, nil
		}
	default:
		return s, errors.New("unsupported sharing settings version")
	}
	if edit != nil {
		if err = edit(&s); err != nil {
			return s, err
		}
	}
	return s, writeJSON(filepath.Join(dir, "sharing.json"), s, replaceDurably)
}
func validName(name string) bool {
	return name != "" && len(name) <= 63 && utf8.ValidString(name) && strings.IndexFunc(name, unicode.IsControl) < 0
}
func mutate(dir, op, name string) (settings, error) {
	return editSettings(dir, func(s *settings) error {
		var err error
		if s.Identity.Seed == nil {
			s.Identity, err = newIdentity()
			if err != nil {
				return err
			}
		}
		switch op {
		case "enable":
			s.Enabled = true
		case "disable":
			s.Grant = nil
			s.Enabled = false
		case "rename":
			name = strings.TrimSpace(name)
			if !validName(name) {
				return errors.New("name must be 1 to 63 UTF-8 bytes without control characters")
			}
			s.Name = name
		case "tailscale-allow":
			s.Tailnet.Allow = name
			if err := s.Tailnet.validate(); err != nil {
				return err
			}
		case "tailscale-backend":
			s.Tailnet.Node = name
			if name == "system" {
				s.Tailnet.Node = ""
			}
			if err := s.Tailnet.validate(); err != nil {
				return err
			}
		case "reset":
			s.Grant = nil
			s.Identity.Secret, err = randomBytes(secretSize)
			if err != nil {
				return err
			}
		default:
			return fmt.Errorf("unknown sharing setting %q", op)
		}
		s.Revision++
		return nil
	})
}
