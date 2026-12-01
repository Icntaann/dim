//go:build tailnetintegration

package main

import (
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"slices"
	"sync/atomic"
	"testing"
	"time"

	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
	"tailscale.com/tstest/integration"
	"tailscale.com/tstest/integration/testcontrol"
	"tailscale.com/types/logger"
)

func localTailnet(t *testing.T) *testcontrol.Server {
	t.Helper()
	control := &testcontrol.Server{
		AllOnline:      true,
		DERPMap:        integration.RunDERPAndSTUN(t, logger.Discard, "127.0.0.1"),
		DNSConfig:      &tailcfg.DNSConfig{Proxied: true},
		MagicDNSDomain: "test.ts.net",
	}
	control.HTTPTestServer = httptest.NewServer(control)
	t.Cleanup(control.HTTPTestServer.Close)
	t.Setenv("TS_CONTROL_URL", control.HTTPTestServer.URL)
	t.Setenv("TS_AUTHKEY", "test-only")
	t.Setenv("TS_NO_LOGS_NO_SUPPORT", "true")
	return control
}

func sameNodeForwarder(t *testing.T, cancelNext *atomic.Bool) string {
	t.Helper()
	node := &tsnet.Server{Dir: t.TempDir(), Hostname: "handoff", Logf: logger.Discard}
	t.Cleanup(func() { node.Close() })
	status, err := node.Up(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	ln, err := node.Listen("tcp", net.JoinHostPort(status.TailscaleIPs[0].String(), tailnetPort))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { ln.Close() })
	go func() {
		for {
			client, err := ln.Accept()
			if err != nil {
				return
			}
			go func() {
				defer client.Close()
				server, err := node.Dial(t.Context(), "tcp", "bravo.test.ts.net:"+tailnetPort)
				if err != nil {
					return
				}
				defer server.Close()
				go func() { io.Copy(server, client); server.Close() }()
				if cancelNext.Swap(false) {
					var response [1]byte
					io.ReadFull(server, response[:])
					return
				}
				io.Copy(client, server)
			}()
		}
	}()
	return "tailscale://" + status.TailscaleIPs[0].String()
}

func TestPackagedTailnet(t *testing.T) {
	control := localTailnet(t)
	var cancelNext atomic.Bool
	handoff := sameNodeForwarder(t, &cancelNext)
	actions := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodPost && r.URL.Path == "/cancel-candidate" {
			cancelNext.Store(true)
			w.WriteHeader(http.StatusNoContent)
			return
		}
		if r.Method != http.MethodPost || (r.URL.Path != "/expire" && r.URL.Path != "/renew") {
			http.NotFound(w, r)
			return
		}
		for _, node := range control.AllNodes() {
			if node.Hostinfo.Hostname() == "bravo" {
				expiry := time.Now().Add(time.Hour)
				if r.URL.Path == "/expire" {
					expiry = time.Now().Add(-time.Minute)
				}
				node.KeyExpiry = expiry
				control.UpdateNode(node)
				w.WriteHeader(http.StatusNoContent)
				return
			}
		}
		http.NotFound(w, r)
	}))
	t.Cleanup(actions.Close)
	go func() {
		ticker := time.NewTicker(50 * time.Millisecond)
		defer ticker.Stop()
		for {
			select {
			case <-t.Context().Done():
				return
			case <-ticker.C:
				for _, peer := range control.AllNodes() {
					tag := map[string]string{"bravo": "tag:dim-share", "alpha-dial-1": "tag:dim-client", "handoff": "tag:dim-handoff"}[peer.Hostinfo.Hostname()]
					if tag != "" && !slices.Contains(peer.Tags, tag) {
						peer.Tags = append(slices.Clone(peer.Tags), tag)
						control.UpdateNode(peer)
					}
				}
			}
		}
	}()
	cmd := exec.CommandContext(t.Context(), "node", "--test", "--test-name-pattern=paired LAN and tailnet", "scripts/native-sharing-flow.mjs")
	cmd.Dir = "../.."
	cmd.Env = append(os.Environ(), "DIM_TEST_TAILNET=1", "DIM_TEST_TAILNET_CONTROL="+actions.URL, "DIM_TEST_TAILNET_HANDOFF="+handoff)
	cmd.Stdout, cmd.Stderr = os.Stdout, os.Stderr
	if err := cmd.Run(); err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	if clientTailnetStatus(t.Context(), dir, "picker") == nil {
		t.Fatal("the picker must offer an authenticated embedded node")
	}
	control.SetExpireAllNodes(true)
	if clientTailnetStatus(t.Context(), dir, "picker") != nil {
		t.Fatal("the picker offered an expired embedded node with saved state")
	}
}

func TestTailnetTUI(t *testing.T) {
	if os.Getenv("DIM_TEST_TAILNET_TMUX") != "1" {
		t.Skip("local tmux suite")
	}
	localTailnet(t)
	cmd := exec.CommandContext(t.Context(), "node", "scripts/tui-tmux/run.mjs", "devices_open_remote_directory_and_return_to_local")
	cmd.Dir = "../.."
	cmd.Stdout, cmd.Stderr = os.Stdout, os.Stderr
	if err := cmd.Run(); err != nil {
		t.Fatal(err)
	}
}
