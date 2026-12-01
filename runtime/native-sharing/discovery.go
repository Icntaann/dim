package main

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"maps"
	"net"
	"net/netip"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"sort"
	"strconv"
	"strings"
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
	Label    string  `json:"label"`
	Routes   []route `json:"routes"`
	Verified bool    `json:"verified"`
	Identity string  `json:"identity,omitempty"`
}

func savedDevices(k known) []device {
	devices := []device{}
	for pin, saved := range k.Devices {
		devices = append(devices, device{Name: saved.Name, Identity: pin, Verified: true, Routes: saved.Routes})
	}
	sort.Slice(devices, func(i, j int) bool {
		if devices[i].Name == devices[j].Name {
			return devices[i].Identity < devices[j].Identity
		}
		return devices[i].Name < devices[j].Name
	})
	return devices
}

func labelDevices(devices []device) {
	counts := map[string]int{}
	used := map[string]bool{}
	for _, d := range devices {
		name := strings.ToLower(d.Name)
		counts[name]++
		used[name] = true
	}
	next := map[string]int{}
	for i, d := range devices {
		label := d.Name
		name := strings.ToLower(d.Name)
		if counts[name] > 1 {
			for used[strings.ToLower(label)] {
				next[name]++
				label = fmt.Sprintf("%s-%d", d.Name, next[name])
			}
			used[strings.ToLower(label)] = true
		}
		devices[i].Label = label
	}
}

type pickerResult struct {
	Devices []device `json:"devices"`
	Methods []string `json:"methods"`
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
	result, err := availableDevices(ctx, dir, st, savedDevices(k), discover)
	if err != nil {
		return err
	}
	for i, d := range result.Devices {
		result.Devices[i].Routes = slices.DeleteFunc(slices.Clone(d.Routes), func(r route) bool { return !slices.Contains(result.Methods, r.Type) })
	}
	result.Devices = slices.DeleteFunc(result.Devices, func(d device) bool { return len(d.Routes) == 0 })
	labelDevices(result.Devices)
	if picker {
		return json.NewEncoder(os.Stdout).Encode(result)
	}
	return json.NewEncoder(os.Stdout).Encode(result.Devices)
}

func availableDevices(ctx context.Context, dir string, st settings, devices []device, discover bool) (pickerResult, error) {
	tailnet := clientTailnetStatus(ctx, dir, st.Tailnet.Node)
	methods := slices.Sorted(maps.Keys(routeDialers))
	if tailnet == nil {
		methods = slices.DeleteFunc(methods, func(kind string) bool { return kind == "tailscale" })
	}
	if discover {
		var err error
		devices, err = browse(ctx, devices, tailnet)
		if err != nil {
			return pickerResult{}, err
		}
	}
	return pickerResult{devices, methods}, nil
}

func browse(ctx context.Context, devices []device, tailnet *ipnstate.Status) ([]device, error) {
	savedCount := len(devices)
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
	found := devices[savedCount:]
	for i := range found {
		slices.SortFunc(found[i].Routes, func(a, b route) int { return strings.Compare(a.address(), b.address()) })
	}
	slices.SortFunc(found, func(a, b device) int { return strings.Compare(a.Routes[0].address(), b.Routes[0].address()) })
	return devices, nil
}
