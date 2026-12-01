package main

import (
	"bufio"
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"maps"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"time"

	"golang.org/x/term"
)

func tokenInput() (string, error) {
	fmt.Fprint(os.Stderr, "Sharing token: ")
	if term.IsTerminal(int(os.Stdin.Fd())) {
		bytes, err := term.ReadPassword(int(os.Stdin.Fd()))
		fmt.Fprintln(os.Stderr)
		return string(bytes), err
	}
	var token strings.Builder
	var byteIn [1]byte
	for token.Len() <= 128 {
		_, err := io.ReadFull(os.Stdin, byteIn[:])
		if errors.Is(err, io.EOF) || byteIn[0] == '\n' {
			break
		}
		if err != nil {
			return "", err
		}
		token.WriteByte(byteIn[0])
	}
	return token.String(), nil
}

const connectTimeout = 22 * time.Second

var errPairingRequired = errors.New("Enter the sharing token shown on the other computer")

type tunnelRequest struct {
	Identity string `json:"identity,omitempty"`
	Token    string `json:"token"`
	Remember bool   `json:"remember"`
}
type tunnelReady struct {
	targetInfo
	Endpoint string `json:"endpoint"`
	Identity string `json:"identity"`
	Address  string `json:"address"`
}

func tunnel(ctx context.Context, dir, address string) error {
	input := bufio.NewReader(os.Stdin)
	line, err := input.ReadString('\n')
	if err != nil {
		return err
	}
	var request tunnelRequest
	if err := json.Unmarshal([]byte(line), &request); err != nil {
		return err
	}
	ctx, stop := context.WithCancel(ctx)
	defer stop()
	go func() { _, _ = io.Copy(io.Discard, input); stop() }()
	err = connect(ctx, dir, address, request.Remember, request.Token != "", nil, &request)
	if errors.Is(err, errPairingRequired) || errors.Is(err, errCredential) {
		return json.NewEncoder(os.Stdout).Encode(struct {
			Pairing string `json:"pairing"`
		}{err.Error()})
	}
	return err
}
func connect(ctx context.Context, dir, address string, saveToken, fresh bool, args []string, request *tunnelRequest) error {
	known, err := readKnown(dir)
	if err != nil {
		return err
	}
	confirmed, routes, err := known.destinations(address)
	if err != nil {
		return err
	}
	if request != nil && request.Identity != "" {
		if confirmed != "" && confirmed != request.Identity {
			return errors.New("the selected computer identity changed; reopen Computers")
		}
		confirmed = request.Identity
	}
	tmp := filepath.Join(os.TempDir(), "dim-link-"+rand.Text()[:12])
	if err := mkdirPrivate(tmp); err != nil {
		return err
	}
	defer os.RemoveAll(tmp)
	endpoint := filepath.Join(tmp, "rpc.sock")
	if runtime.GOOS == "windows" {
		suffix, err := randomBytes(24)
		if err != nil {
			return err
		}
		endpoint = `\\.\pipe\dim-link-` + encoding.EncodeToString(suffix)
	}
	st, err := readSettings(dir)
	if err != nil {
		return err
	}
	cfg := terminalSessionConfig{Endpoint: endpoint, ClientDir: dir, TailnetNode: st.Tailnet.Node}
	var pair lanPairing
	var link *linkHost
	var info targetInfo
	var selected route
	deadline := time.Now().Add(connectTimeout)
	if !fresh && known.Devices[confirmed].Token.pin != nil {
		pair = known.Devices[confirmed].lanPairing
		link, info, selected, err = dialRoutes(ctx, deadline, tmp, routes, cfg, &pair)
	} else if !fresh && confirmed == "" {
		pins := slices.Sorted(maps.Keys(known.Devices))
		for index, pin := range pins {
			computer := known.Devices[pin]
			if !slices.ContainsFunc(computer.Routes, route.supported) {
				continue
			}
			pair = computer.lanPairing
			pinDeadline := time.Now().Add(time.Until(deadline) / time.Duration(len(pins)-index))
			link, info, selected, err = dialRoutes(ctx, pinDeadline, tmp, routes, cfg, &pair)
			if err == nil || !errors.Is(err, errPinMismatch) {
				break
			}
		}
		if errors.Is(err, errPinMismatch) {
			err = nil
		}
	}
	if err != nil {
		if request == nil && errors.Is(err, errCredential) {
			return fmt.Errorf("reconnect with --pair and the current sharing token: %w", err)
		}
		return err
	}
	if link == nil {
		var token string
		if request != nil {
			token = request.Token
			if token == "" {
				return errPairingRequired
			}
		} else {
			token, err = tokenInput()
			if err != nil {
				return err
			}
		}
		cred, err := parseCredential(token)
		if err != nil {
			return err
		}
		if request != nil && request.Identity != "" && request.Identity != encoding.EncodeToString(cred.pin) {
			return errors.New("sharing token belongs to a different computer")
		}
		if confirmed != "" && confirmed != encoding.EncodeToString(cred.pin) {
			routes = routes[:1]
		}
		pair = lanPairing{Token: cred}
		link, info, selected, err = dialRoutes(ctx, time.Now().Add(connectTimeout), tmp, routes, cfg, &pair)
		if err != nil {
			return err
		}
	}
	defer link.close()
	if info.Link != "" && info.Link != selected.Type {
		return errors.New("shared computer reported a different link kind")
	}
	info.Link = selected.Type
	endpoint = link.endpoint
	if saveToken {
		if err = remember(dir, selected, info.Name, pair); err != nil {
			return err
		}
	}
	address = selected.address()
	id := encoding.EncodeToString(pair.Token.pin)
	if request != nil {
		if err := json.NewEncoder(os.Stdout).Encode(tunnelReady{info, endpoint, id, address}); err != nil {
			return err
		}
		select {
		case <-ctx.Done():
			return nil
		case <-link.done:
			return link.err
		}
	}
	cmd := exec.CommandContext(ctx, sibling("dimcode"), args...)
	cmd.Env = append(os.Environ(), "DIMCODE_TERMINAL_PROXY="+endpoint, "DIMCODE_TERMINAL_WORKSPACE="+info.WorkingDirectory, "DIMCODE_TERMINAL_NAME="+info.Name, "DIMCODE_TERMINAL_ID="+id, "DIMCODE_TERMINAL_ADDRESS="+address)
	cmd.Stdin, cmd.Stdout, cmd.Stderr = os.Stdin, os.Stdout, os.Stderr
	return cmd.Run()
}

func dialRoutes(ctx context.Context, deadline time.Time, dir string, routes []route, cfg terminalSessionConfig, pair *lanPairing) (*linkHost, targetInfo, route, error) {
	var failures []error
	for index, address := range routes {
		if ctx.Err() != nil {
			return nil, targetInfo{}, route{}, ctx.Err()
		}
		attempt, cancel := context.WithTimeout(ctx, time.Until(deadline)/time.Duration(len(routes)-index))
		candidate := cfg
		if runtime.GOOS == "windows" {
			candidate.Endpoint += "-" + strconv.Itoa(index)
		} else {
			candidate.Endpoint = filepath.Join(dir, strconv.Itoa(index)+".sock")
		}
		dial := routeDialers[address.Type]
		link, info, err := dial(ctx, attempt, dir, address.Endpoint, candidate, pair)
		cancel()
		if err == nil {
			return link, info, address, nil
		}
		var refusal admissionRefusal
		if errors.As(err, &refusal) {
			return nil, targetInfo{}, route{}, err
		}
		failures = append(failures, err)
	}
	return nil, targetInfo{}, route{}, errors.Join(failures...)
}

var routeDialers = map[string]func(context.Context, context.Context, string, string, terminalSessionConfig, *lanPairing) (*linkHost, targetInfo, error){
	"lan":       connectLAN,
	"tailscale": connectTailnet,
}
