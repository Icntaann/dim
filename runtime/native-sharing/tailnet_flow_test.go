//go:build tailnetintegration

package main

import (
	"net/http/httptest"
	"os"
	"os/exec"
	"slices"
	"testing"
	"time"

	"tailscale.com/tailcfg"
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

func TestPackagedTailnet(t *testing.T) {
	control := localTailnet(t)
	go func() {
		ticker := time.NewTicker(50 * time.Millisecond)
		defer ticker.Stop()
		for {
			select {
			case <-t.Context().Done():
				return
			case <-ticker.C:
				for _, peer := range control.AllNodes() {
					tag := map[string]string{"bravo": "tag:dim-share", "alpha-dial-1": "tag:dim-client"}[peer.Hostinfo.Hostname()]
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
	cmd.Env = append(os.Environ(), "DIM_TEST_TAILNET=1")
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
