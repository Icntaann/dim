package main

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/x509"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"testing/synctest"
	"time"

	"github.com/arcships/rutis-network/link/tcp"
)

func TestPairingSurvivesRouteAndNameChangesButNotTokenReset(t *testing.T) {
	server, client := t.TempDir(), t.TempDir()
	initial, err := readSettings(server)
	if err != nil || initial.Enabled {
		t.Fatal("a new installation must be off", err)
	}
	before, err := mutate(server, "enable", "")
	if err != nil {
		t.Fatal(err)
	}
	original := before.Identity.token()
	proof, err := parseCredential(original)
	if err != nil {
		t.Fatal(err)
	}
	for _, endpoint := range []string{"office.local:7443", "office.test:7443"} {
		if err = remember(client, route{"lan", endpoint}, "Office", lanPairing{Token: proof}); err != nil {
			t.Fatal(err)
		}
	}
	saved, err := readKnown(client)
	if err != nil || len(saved.Devices) != 1 || len(saved.Devices[encoding.EncodeToString(proof.pin)].Routes) != 2 {
		t.Fatal("two verified routes must share one credential", err)
	}
	renamed, err := mutate(server, "rename", "Desk")
	if err != nil {
		t.Fatal(err)
	}
	if renamed.Identity.token() != original {
		t.Fatal("renaming changed the credential")
	}
	reset, err := mutate(server, "reset", "")
	if err != nil {
		t.Fatal(err)
	}
	newCred, err := parseCredential(reset.Identity.token())
	if err != nil || !bytes.Equal(proof.pin, newCred.pin) || bytes.Equal(proof.secret, newCred.secret) {
		t.Fatal("reset must rotate the secret and retain the identity", err)
	}
}

func TestReassignedAddressResolvesToItsCurrentComputer(t *testing.T) {
	dir := t.TempDir()
	var current string
	for range 2 {
		id, err := newIdentity()
		if err != nil {
			t.Fatal(err)
		}
		token, err := parseCredential(id.token())
		if err != nil {
			t.Fatal(err)
		}
		current = encoding.EncodeToString(token.pin)
		if err := remember(dir, route{"lan", "desk:7443"}, "Desk", lanPairing{Token: token}); err != nil {
			t.Fatal(err)
		}
	}
	k, err := readKnown(dir)
	if err != nil {
		t.Fatal(err)
	}
	pin, _, err := k.destinations("Desk")
	if err != nil || pin != current || len(k.Devices) != 1 {
		t.Fatalf("name must select the current address owner: %q, %v", pin, err)
	}
}

func TestAmbiguousOrUnrecognizedRememberedDevicesCannotBeUsedOrOverwritten(t *testing.T) {
	id, err := newIdentity()
	if err != nil {
		t.Fatal(err)
	}
	c, err := parseCredential(id.token())
	if err != nil {
		t.Fatal(err)
	}
	for label, data := range map[string]string{
		"repeated route":      fmt.Sprintf(`{"version":2,"devices":{%q:{"name":"Desk","token":%q,"routes":[{"type":"lan","endpoint":"desk:7443"},{"type":"lan","endpoint":"desk:7443"}]}}}`, encoding.EncodeToString(c.pin), c.token()),
		"wrong stored pin":    fmt.Sprintf(`{"version":2,"devices":{"wrong":{"name":"Desk","token":%q}}}`, c.token()),
		"unsupported version": `{"version":3,"devices":{}}`,
	} {
		t.Run(label, func(t *testing.T) {
			home := t.TempDir()
			dir := filepath.Join(home, "sharing")
			if err := os.Mkdir(dir, 0700); err != nil {
				t.Fatal(err)
			}
			path := filepath.Join(dir, "devices.json")
			if err := os.WriteFile(path, []byte(data), 0600); err != nil {
				t.Fatal(err)
			}
			if err := run(t.Context(), []string{"--home", home, "known"}); err == nil {
				t.Fatal("invalid stored identities became available")
			}
			if err := remember(dir, route{"lan", "desk:7443"}, "Desk", lanPairing{Token: c}); err == nil {
				t.Fatal("a new pairing overwrote an unreadable store")
			}
			after, err := os.ReadFile(path)
			if err != nil || string(after) != data {
				t.Fatal("invalid stored identities were modified", err)
			}
		})
	}
}

func TestParseCredentialAcceptsTheGroupedTokenTheSettingsPageShows(t *testing.T) {
	created, err := newIdentity()
	if err != nil {
		t.Fatal(err)
	}
	compact := created.token()
	grouped := groupToken(compact)
	expected, err := parseCredential(compact)
	if err != nil {
		t.Fatal(err)
	}
	actual, err := parseCredential(grouped)
	if err != nil {
		t.Fatalf("grouped token: %v", err)
	}
	if !bytes.Equal(expected.pin, actual.pin) || !bytes.Equal(expected.secret, actual.secret) {
		t.Fatal("the grouped form must name the same credential")
	}
	if _, err := parseCredential(grouped + "A"); err == nil {
		t.Fatal("a token of the wrong length must be rejected")
	}
}

func TestRememberedTokensStayInTheCompactFormat(t *testing.T) {
	created, err := newIdentity()
	if err != nil {
		t.Fatal(err)
	}
	compact := created.token()
	grouped := groupToken(compact)
	if compact == grouped {
		t.Fatal("the grouped form must differ from the compact one")
	}
	for _, entered := range []string{compact, grouped} {
		dir := t.TempDir()
		cred, err := parseCredential(entered)
		if err != nil {
			t.Fatalf("%q: %v", entered, err)
		}
		if err = remember(dir, route{"lan", "192.0.2.10:7443"}, "office-pc", lanPairing{Token: cred}); err != nil {
			t.Fatal(err)
		}
		var disk struct {
			Devices map[string]struct {
				Token string `json:"token"`
			} `json:"devices"`
		}
		if err := load(filepath.Join(dir, "devices.json"), &disk); err != nil {
			t.Fatal(err)
		}
		saved := disk.Devices[encoding.EncodeToString(cred.pin)].Token
		if saved != compact {
			t.Fatalf("entered %q, saved %q, want %q", entered, saved, compact)
		}
	}
}

// groupToken is the grouped form the settings page draws.
func groupToken(compact string) string {
	var grouped strings.Builder
	for index, part := range strings.Split(compact, "-") {
		if index > 0 {
			grouped.WriteByte('-')
		}
		for start := 0; start < len(part); start += 4 {
			if start > 0 {
				grouped.WriteByte('-')
			}
			grouped.WriteString(part[start:min(start+4, len(part))])
		}
	}
	return grouped.String()
}

func TestLANEnrollmentChecksProofKeyIssuerAndReset(t *testing.T) {
	server := t.TempDir()
	s, err := mutate(server, "enable", "")
	if err != nil {
		t.Fatal(err)
	}
	ca, err := s.Identity.lanIssuer()
	if err != nil {
		t.Fatal(err)
	}
	_, key, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	csr, err := x509.CreateCertificateRequest(rand.Reader, &x509.CertificateRequest{}, key)
	if err != nil {
		t.Fatal(err)
	}
	request := enrollmentRequest{Operation: "enroll", Secret: s.Identity.Secret, CSR: csr}
	issue := func(r enrollmentRequest) enrollmentReply {
		t.Helper()
		reply, err := s.Identity.enroll(r, ca.cert.Raw)
		if err != nil {
			t.Fatal(err)
		}
		return reply
	}
	reply := issue(request)
	client := lanCertificate{Issuer: reply.Issuer, Leaf: reply.Certificate, Seed: key.Seed()}
	if err := client.validate(); err != nil {
		t.Fatal(err)
	}
	other := client
	other.Seed = make([]byte, ed25519.SeedSize)
	if other.validate() == nil {
		t.Fatal("client accepted a certificate for another key")
	}
	damaged := request
	damaged.CSR = bytes.Clone(csr)
	damaged.CSR[len(csr)-1] ^= 1
	if issue(damaged).Error != "admission-malformed" {
		t.Fatal("invalid CSR was accepted")
	}
	s, err = mutate(server, "reset", "")
	if err != nil {
		t.Fatal(err)
	}
	ca, err = s.Identity.lanIssuer()
	if err != nil {
		t.Fatal(err)
	}
	if issue(request).Error != "admission-denied" {
		t.Fatal("old credential could still enroll")
	}
	client.Issuer = ca.cert.Raw
	if client.validate() == nil {
		t.Fatal("new issuer accepted an old certificate")
	}
}

func TestTerminalHandoffRejectsPublishedEndpointAfterExitOrDeadline(t *testing.T) {
	dir := t.TempDir()
	if err := save(filepath.Join(dir, "target.json"), terminalAdmission{Target: &targetInfo{Name: "Desk", WorkingDirectory: dir}}); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "ready"), nil, 0600); err != nil {
		t.Fatal(err)
	}
	h := linkHost{dir: dir, done: make(chan struct{})}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if _, err := h.waitForTerminal(ctx, dir); !errors.Is(err, context.Canceled) {
		t.Fatalf("expired route accepted: %v", err)
	}
	close(h.done)
	if _, err := h.waitForTerminal(t.Context(), dir); !errors.Is(err, net.ErrClosed) {
		t.Fatalf("closed route accepted: %v", err)
	}
}

type liveRegistrationRow struct {
	context.Context
	done chan struct{}
}

func (row liveRegistrationRow) Done() <-chan struct{} { return row.done }

func TestRegistrationSessionsReleaseResourcesWhileTheRowRemainsLive(t *testing.T) {
	dir := t.TempDir()
	st, err := mutate(dir, "enable", "")
	if err != nil {
		t.Fatal(err)
	}
	synctest.Test(t, func(t *testing.T) {
		row := liveRegistrationRow{context.Background(), make(chan struct{})}
		s := registrationSessions{row: row, cfg: registrationConfig{SettingsDir: dir, Generation: st.Identity.generation(), Port: 7444}, pending: make(map[*registrationPeer]struct{})}
		open := func() (net.Conn, <-chan error) {
			t.Helper()
			peer, listener := net.Pipe()
			done, err := tcp.Open(row, listener, tcp.Sessions{Open: s.Open})
			if err != nil {
				t.Fatal(err)
			}
			return peer, done
		}
		exchange := func(peer net.Conn, request enrollmentRequest) enrollmentReply {
			t.Helper()
			frame, err := json.Marshal(request)
			if err != nil {
				t.Fatal(err)
			}
			if _, err = peer.Write(binary.BigEndian.AppendUint32(nil, uint32(len(frame)))); err != nil {
				t.Fatal(err)
			}
			if _, err = peer.Write(frame); err != nil {
				t.Fatal(err)
			}
			var size uint32
			if err := binary.Read(peer, binary.BigEndian, &size); err != nil {
				t.Fatal(err)
			}
			reply := enrollmentReply{}
			if err := json.NewDecoder(io.LimitReader(peer, int64(size))).Decode(&reply); err != nil {
				t.Fatal(err)
			}
			return reply
		}
		idle, expired := open()
		defer idle.Close()
		left, ended := open()
		left.Close()
		if err := <-ended; err != nil {
			t.Fatal(err)
		}
		rejected, ended := open()
		if reply := exchange(rejected, enrollmentRequest{Operation: "enroll"}); reply.Error != "admission-denied" || reply.Port != 0 {
			t.Fatalf("unexpected enrollment refusal: %+v", reply)
		}
		rejected.Close()
		if err := <-ended; err != nil {
			t.Fatal(err)
		}
		time.Sleep(9 * time.Second)
		other, ended := open()
		time.Sleep(2 * time.Second)
		select {
		case err := <-expired:
			if err != nil {
				t.Fatal(err)
			}
		default:
			t.Fatal("idle enrollment stayed open after its deadline")
		}
		if reply := exchange(other, enrollmentRequest{Operation: "locate"}); reply.Error != "" || reply.Port != 7444 {
			t.Fatalf("another enrollment was interrupted: %+v", reply)
		}
		other.Close()
		if err := <-ended; err != nil {
			t.Fatal(err)
		}
	})
}
