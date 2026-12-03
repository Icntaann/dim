package main

import (
	"bytes"
	"errors"
	"fmt"
	"net"
	"net/netip"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"github.com/gofrs/flock"
)

type route struct {
	Type     string `json:"type"`
	Endpoint string `json:"endpoint"`
}

type devicePairing struct {
	Credential  credential      `json:"credential"`
	Input       *pairInput      `json:"-"`
	Certificate *lanCertificate `json:"certificate,omitempty"`
}

type savedComputer struct {
	devicePairing
	Name      string  `json:"name"`
	Routes    []route `json:"routes"`
	Preferred string  `json:"preferred,omitempty"`
}

type manualRoute struct {
	route
	Name string `json:"name"`
}

type known struct {
	Version int                      `json:"version"`
	Devices map[string]savedComputer `json:"devices"`
	Manual  []manualRoute            `json:"manual"`
}

func readKnown(dir string) (known, error) {
	lock := flock.New(filepath.Join(dir, "known.lock"))
	if err := lock.Lock(); err != nil {
		return known{}, err
	}
	defer lock.Unlock()
	return loadKnown(dir)
}
func loadKnown(dir string) (known, error) {
	var k known
	if err := os.Remove(filepath.Join(dir, "known.json")); err != nil && !errors.Is(err, os.ErrNotExist) {
		return k, err
	}
	err := load(filepath.Join(dir, "devices.json"), &k)
	if errors.Is(err, os.ErrNotExist) {
		return known{Version: 3, Devices: map[string]savedComputer{}, Manual: []manualRoute{}}, nil
	}
	if err != nil {
		return k, err
	}
	if k.Version == 2 {
		if err := os.Remove(filepath.Join(dir, "devices.json")); err != nil {
			return k, err
		}
		return known{Version: 3, Devices: map[string]savedComputer{}, Manual: []manualRoute{}}, nil
	}
	if k.Version != 3 {
		return k, errors.New("unsupported remembered computers version")
	}
	if k.Devices == nil {
		return k, errors.New("invalid remembered devices")
	}
	owners := make(map[route]string)
	for pin, c := range k.Devices {
		if len(c.Credential.Pin) != pinSize || len(c.Credential.Secret) != secretSize || pin != encoding.EncodeToString(c.Credential.Pin) || !validName(c.Name) {
			return k, errors.New("invalid remembered device identity")
		}
		for _, r := range c.Routes {
			if r.Type == "" || r.Endpoint == "" || owners[r] != "" {
				return k, errors.New("invalid or ambiguous remembered route")
			}
			owners[r] = pin
		}
	}
	return k, nil
}

func (k known) owner(r route) string {
	for pin, c := range k.Devices {
		if slices.Contains(c.Routes, r) {
			return pin
		}
	}
	return ""
}

const tailnetPort = "7445"

func (r route) address() string {
	return r.Type + "://" + r.Endpoint
}

func (r route) supported() bool {
	_, ok := sharingMethods[r.Type]
	return ok
}

func startingWith(saved []route, r route) []route {
	routes := []route{r}
	for _, other := range saved {
		if other.Type == r.Type && other != r {
			routes = append(routes, other)
		}
	}
	for _, other := range saved {
		if other.Type != r.Type {
			routes = append(routes, other)
		}
	}
	return routes
}

func endpointHost(endpoint string) string {
	if host, _, err := net.SplitHostPort(endpoint); err == nil {
		return host
	}
	return strings.TrimSuffix(strings.TrimPrefix(endpoint, "["), "]")
}

func (r route) host() string {
	if host := sharingMethods[r.Type].host; host != nil {
		return host(r.Endpoint)
	}
	return ""
}

func resolveTarget(target string, devices []device, selected string) (string, []route, error) {
	kind, value, qualified := strings.Cut(target, "://")
	if !qualified {
		kind, value = "lan", target
	}
	ip, ipErr := netip.ParseAddr(strings.Trim(value, "[]"))
	var matches []int
	var routes []route
	for i, d := range devices {
		if qualified && selected != "" && d.Identity == selected && slices.Contains(d.Routes, route{kind, value}) {
			return selected, startingWith(d.Routes, route{kind, value}), nil
		}
		named := !qualified && d.Verified && strings.EqualFold(d.Name, target)
		var matched []route
		for _, r := range d.Routes {
			if qualified && r.Type != kind {
				continue
			}
			host := r.host()
			equal := r.Endpoint == value || (host != "" && strings.EqualFold(host, value))
			if ipErr == nil && host != "" {
				addr, err := netip.ParseAddr(host)
				equal = err == nil && addr.Unmap() == ip.Unmap()
			}
			if equal {
				matched = append(matched, r)
			}
		}
		if !named && len(matched) == 0 {
			continue
		}
		matches = append(matches, i)
		routes = d.Routes
		if len(matched) > 0 {
			if d.Verified {
				routes = startingWith(d.Routes, matched[0])
			} else {
				routes = matched
			}
		}
	}
	switch len(matches) {
	case 0:
		return "", nil, nil
	case 1:
		return devices[matches[0]].Identity, routes, nil
	default:
		labelDevices(devices)
		var labels []string
		for _, i := range matches {
			d := devices[i]
			label := d.Label
			for _, r := range d.Routes {
				if addr, err := netip.ParseAddr(r.host()); err == nil {
					label += " (" + addr.String() + ")"
					break
				}
			}
			labels = append(labels, label)
		}
		return "", nil, fmt.Errorf("multiple computers match: %s. Select a computer in /devices", strings.Join(labels, ", "))
	}
}

func editKnown(dir string, edit func(*known) error) error {
	lock := flock.New(filepath.Join(dir, "known.lock"))
	if err := lock.Lock(); err != nil {
		return err
	}
	defer lock.Unlock()
	k, err := loadKnown(dir)
	if err != nil {
		return err
	}
	if err := edit(&k); err != nil {
		return err
	}
	return writeJSON(filepath.Join(dir, "devices.json"), k, replaceDurably)
}

func forget(dir, target string) error {
	return editKnown(dir, func(k *known) error {
		pin, byID := strings.CutPrefix(target, "id://")
		if !byID {
			var err error
			pin, _, err = resolveTarget(target, savedDevices(*k), "")
			if err != nil {
				return err
			}
		}
		if _, ok := k.Devices[pin]; !ok {
			return errors.New("no remembered computer matches this target")
		}
		delete(k.Devices, pin)
		return nil
	})
}

func (before known) remember(dir string, r route, name string, pair devicePairing) error {
	return editKnown(dir, func(k *known) error {
		pin := encoding.EncodeToString(pair.Credential.Pin)
		c, exists := k.Devices[pin]
		if _, remembered := before.Devices[pin]; remembered && !exists {
			return errors.New("this pairing was forgotten while connecting")
		}
		if owner := k.owner(r); owner != "" && owner != pin {
			return errors.New("this address belongs to another remembered computer; forget the old pairing before replacing it")
		}
		if pair.Certificate == nil && bytes.Equal(c.Credential.Secret, pair.Credential.Secret) {
			pair.Certificate = c.Certificate
		}
		c.Name, c.Preferred, c.devicePairing = name, r.Type, pair
		c.Routes = startingWith(c.Routes, r)
		k.Devices[pin] = c
		return nil
	})
}
