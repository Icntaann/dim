//go:build rcpintegration && !windows

package main

import (
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/gorilla/websocket"
)

func TestPackagedRCP(t *testing.T) {
	host, client := make(chan *websocket.Conn, 1), make(chan *websocket.Conn, 1)
	stop := make(chan struct{})
	var versions, credentials atomic.Int32
	upgrader := websocket.Upgrader{}
	relay := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		send, receive := host, client
		switch r.URL.Query().Get("role") {
		case "client":
			send, receive = client, host
		case "daemon":
		default:
			http.Error(w, "unknown role", http.StatusBadRequest)
			return
		}
		conn, err := upgrader.Upgrade(w, r, nil)
		if err != nil {
			return
		}
		defer conn.Close()
		var refusal byte
		switch r.URL.Path {
		case "/version":
			versions.Add(1)
			refusal = 1
		case "/credential":
			credentials.Add(1)
			refusal = 2
		}
		if refusal != 0 {
			if _, _, err := conn.ReadMessage(); err == nil {
				_ = conn.WriteMessage(websocket.BinaryMessage, []byte{'R', 'C', 'P', 'E', refusal})
			}
			return
		}
		select {
		case send <- conn:
		case <-stop:
			return
		}
		var peer *websocket.Conn
		select {
		case peer = <-receive:
		case <-stop:
			return
		}
		for {
			kind, frame, err := conn.ReadMessage()
			if err != nil {
				return
			}
			if len(frame) > 4096+33 {
				t.Error("encrypted RCP frame exceeded negotiated message limit")
				return
			}
			if peer.WriteMessage(kind, frame) != nil {
				return
			}
		}
	}))
	defer relay.Close()
	defer close(stop)
	cmd := exec.CommandContext(t.Context(), "node", "--test", "--test-name-pattern=negotiated RCP", "scripts/native-sharing-flow.mjs")
	cmd.Dir = "../.."
	cmd.Env = append(os.Environ(), "DIM_TEST_RCP_RELAY=ws"+strings.TrimPrefix(relay.URL, "http"))
	cmd.Stdout, cmd.Stderr = os.Stdout, os.Stderr
	if err := cmd.Run(); err != nil {
		t.Fatal(err)
	}
	if versions.Load() != 1 || credentials.Load() != 2 {
		t.Fatalf("handshake attempts before permanent refusal: version=%d, credential=%d", versions.Load(), credentials.Load())
	}
}
