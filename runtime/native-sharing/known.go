package main

import (
	"errors"
	"net"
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

type lanPairing struct {
	Token       credential      `json:"token"`
	Certificate *lanCertificate `json:"certificate,omitempty"`
}

type savedComputer struct {
	lanPairing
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
	var k known
	if err := os.Remove(filepath.Join(dir, "known.json")); err != nil && !errors.Is(err, os.ErrNotExist) {
		return k, err
	}
	err := load(filepath.Join(dir, "devices.json"), &k)
	if errors.Is(err, os.ErrNotExist) {
		return known{Version: 2, Devices: map[string]savedComputer{}, Manual: []manualRoute{}}, nil
	}
	if err != nil {
		return k, err
	}
	if k.Version != 2 {
		return k, errors.New("unsupported remembered computers version")
	}
	if k.Devices == nil {
		return k, errors.New("invalid remembered devices")
	}
	owners := make(map[route]string)
	for pin, c := range k.Devices {
		if len(c.Token.pin) == 0 || pin != encoding.EncodeToString(c.Token.pin) || !validName(c.Name) {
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

func (c savedComputer) lanEndpoints() []string {
	var endpoints []string
	for _, r := range c.Routes {
		if r.Type == "lan" {
			endpoints = append(endpoints, r.Endpoint)
		}
	}
	return endpoints
}

func (k known) destinations(target string) (string, []string, error) {
	endpoint := target
	if _, _, err := net.SplitHostPort(endpoint); err != nil {
		endpoint = net.JoinHostPort(strings.Trim(endpoint, "[]"), "7443")
	}
	if pin := k.owner(route{"lan", endpoint}); pin != "" {
		routes := k.Devices[pin].lanEndpoints()
		return pin, append([]string{endpoint}, slices.DeleteFunc(routes, func(s string) bool { return s == endpoint })...), nil
	}
	var pin string
	for id, c := range k.Devices {
		if c.Name == target && len(c.lanEndpoints()) != 0 {
			if pin != "" {
				return "", nil, errors.New("multiple saved computers have this name; enter an address")
			}
			pin = id
		}
	}
	if pin == "" {
		return "", []string{endpoint}, nil
	}
	endpoints := k.Devices[pin].lanEndpoints()
	return pin, endpoints, nil
}

func remember(dir, address, name string, pair lanPairing) error {
	lock := flock.New(filepath.Join(dir, "known.lock"))
	if err := lock.Lock(); err != nil {
		return err
	}
	defer lock.Unlock()
	k, err := readKnown(dir)
	if err != nil {
		return err
	}
	r := route{"lan", address}
	pin := encoding.EncodeToString(pair.Token.pin)
	if previous := k.owner(r); previous != "" && previous != pin {
		c := k.Devices[previous]
		c.Routes = slices.DeleteFunc(c.Routes, func(other route) bool { return other == r })
		if len(c.Routes) == 0 {
			delete(k.Devices, previous)
		} else {
			k.Devices[previous] = c
		}
	}
	c := k.Devices[pin]
	c.Name, c.Preferred, c.lanPairing = name, r.Type, pair
	c.Routes = append([]route{r}, slices.DeleteFunc(c.Routes, func(other route) bool { return other == r })...)
	k.Devices[pin] = c
	return save(filepath.Join(dir, "devices.json"), k)
}
