package main

import (
	"context"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"slices"
	"sort"
	"strings"
	"sync/atomic"
	"time"

	"github.com/arcships/rutis-network/link/rcp"
	"github.com/coreos/go-oidc/v3/oidc"
	"github.com/gofrs/flock"
	"golang.org/x/oauth2"
)

type accountPrincipal struct {
	Issuer     string `json:"issuer"`
	Subject    string `json:"subject"`
	Epoch      string `json:"credentialEpoch"`
	Generation uint64 `json:"generation"`
}

type controllerSetup struct {
	Identity   string   `json:"-"`
	ComputerID string   `json:"computerId,omitempty"`
	Generation string   `json:"generation,omitempty"`
	Operation  string   `json:"operation"`
	Scopes     []string `json:"scopes"`
	ClientID   string   `json:"clientId"`
	Manager    string   `json:"manager"`
	Redirect   string   `json:"redirectUri"`
	Code       string   `json:"code"`
}

type pendingControllerToken struct {
	Token   oauth2.Token `json:"token"`
	IDToken string       `json:"idToken,omitempty"`
	Scope   string       `json:"scope,omitempty"`
}

type controllerGrant struct {
	Scopes   []string                `json:"scopes"`
	Version  int                     `json:"version"`
	Account  accountPrincipal        `json:"account"`
	ClientID string                  `json:"clientId"`
	Manager  string                  `json:"manager"`
	Token    oauth2.Token            `json:"token"`
	Pending  *pendingControllerToken `json:"pending,omitempty"`
}

func accountHTTPClient() *http.Client {
	return &http.Client{Timeout: 15 * time.Second, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
}

var errAccountUnavailable = errors.New("account service is temporarily unavailable")

type accountIdentityTransport struct{ unavailable atomic.Bool }

func (t *accountIdentityTransport) RoundTrip(req *http.Request) (*http.Response, error) {
	resp, err := http.DefaultTransport.RoundTrip(req)
	if err != nil {
		t.unavailable.Store(true)
		return nil, errAccountUnavailable
	}
	if resp.StatusCode == http.StatusTooManyRequests || resp.StatusCode >= 500 {
		resp.Body.Close()
		t.unavailable.Store(true)
		return nil, errAccountUnavailable
	}
	return resp, nil
}

func accountIdentityClient() *http.Client {
	client := accountHTTPClient()
	client.Transport = &accountIdentityTransport{}
	return client
}

func temporaryAccountError(err error) bool {
	var refusal managerRefusal
	return errors.Is(err, errAccountUnavailable) || errors.Is(err, errManagerUnavailable) || errors.Is(err, context.DeadlineExceeded) || errors.As(err, &refusal) && (refusal.status >= 500 || refusal.status == http.StatusTooManyRequests || refusal.status == http.StatusConflict)
}

func identityError(err error, message string) error {
	if temporaryAccountError(err) {
		return errAccountUnavailable
	}
	return errors.New(message)
}

func trustedEndpoint(address string) bool {
	u, err := url.Parse(address)
	if err != nil || u.Hostname() == "" || u.User != nil || u.RawQuery != "" || u.Fragment != "" {
		return false
	}
	return u.Scheme == "https" || u.Scheme == "http" && net.ParseIP(u.Hostname()).IsLoopback()
}

func browserGrant(ctx context.Context, provider *oidc.Provider, config oauth2.Config, subject string, required []string, open func(string) error) (*oauth2.Token, error) {
	redirect, err := url.Parse(config.RedirectURL)
	if err != nil || redirect.Scheme != "http" || redirect.User != nil || redirect.RawQuery != "" || redirect.Fragment != "" || redirect.Port() == "" ||
		!(net.ParseIP(redirect.Hostname()).IsLoopback() || redirect.Hostname() == "localhost") || redirect.Path == "" {
		return nil, errors.New("a registered loopback callback is required")
	}
	addr := redirect.Host
	if redirect.Hostname() == "localhost" {
		addr = net.JoinHostPort("127.0.0.1", redirect.Port())
	}
	listener, err := net.Listen("tcp", addr)
	if err != nil {
		return nil, errors.New("the authorization callback address is unavailable")
	}
	defer listener.Close()
	verifier, state, nonce := oauth2.GenerateVerifier(), oauth2.GenerateVerifier(), oauth2.GenerateVerifier()
	code := make(chan string, 1)
	server := &http.Server{ReadHeaderTimeout: 3 * time.Second, WriteTimeout: 3 * time.Second, MaxHeaderBytes: 8192, Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Cache-Control", "no-store")
		w.Header().Set("Referrer-Policy", "no-referrer")
		q := r.URL.Query()
		if r.Method != http.MethodGet || r.Host != redirect.Host || r.URL.Path != redirect.Path || len(q["state"]) != 1 || subtle.ConstantTimeCompare([]byte(q.Get("state")), []byte(state)) != 1 {
			http.Error(w, "Invalid authorization callback", http.StatusBadRequest)
			return
		}
		value := q.Get("code")
		if q.Has("error") || len(q["code"]) != 1 {
			value = ""
		}
		select {
		case code <- value:
		default:
			http.Error(w, "Authorization already received", http.StatusConflict)
			return
		}
		fmt.Fprintln(w, "Return to Dim to continue.")
	})}
	defer server.Close()
	go server.Serve(listener)
	if err := open(config.AuthCodeURL(state, oauth2.S256ChallengeOption(verifier), oidc.Nonce(nonce))); err != nil {
		return nil, err
	}
	var value string
	select {
	case <-ctx.Done():
		return nil, ctx.Err()
	case value = <-code:
	}
	if value == "" {
		return nil, errors.New("remote access authorization was declined")
	}
	token, err := config.Exchange(ctx, value, oauth2.VerifierOption(verifier))
	if err != nil {
		return nil, errors.New("the account service rejected the remote authorization")
	}
	if !strings.EqualFold(token.TokenType, "bearer") || token.RefreshToken == "" {
		return nil, errors.New("remote authorization has no refresh grant")
	}
	if err := verifyControllerToken(ctx, provider, config.ClientID, subject, token, nonce, true, required); err != nil {
		return nil, err
	}
	return token, nil
}

func verifyControllerToken(ctx context.Context, provider *oidc.Provider, clientID, subject string, token *oauth2.Token, nonce string, initial bool, required []string) error {
	scope, _ := token.Extra("scope").(string)
	if initial || scope != "" {
		granted := strings.Fields(scope)
		for _, needed := range required {
			if !slices.Contains(granted, needed) {
				return errors.New("the account did not grant remote access")
			}
		}
	}
	id, _ := token.Extra("id_token").(string)
	if initial || id != "" {
		keys := &accountIdentityTransport{}
		client := accountHTTPClient()
		client.Transport = keys
		verifier := provider.VerifierContext(oidc.ClientContext(ctx, client), &oidc.Config{ClientID: clientID})
		claims, err := verifier.Verify(ctx, id)
		if err != nil && (keys.unavailable.Load() || errors.Is(ctx.Err(), context.DeadlineExceeded)) {
			return errAccountUnavailable
		}
		if err != nil || claims.Subject != subject || initial && claims.Nonce != nonce {
			return errors.New("remote authorization belongs to another login")
		}
		var audience struct {
			AuthorizedParty string `json:"azp"`
		}
		if err := claims.Claims(&audience); err != nil || (len(claims.Audience) > 1 || audience.AuthorizedParty != "") && audience.AuthorizedParty != clientID {
			return errors.New("remote authorization belongs to another client")
		}
	}
	who, err := provider.UserInfo(ctx, oauth2.StaticTokenSource(token))
	if err != nil {
		return identityError(err, "the remote account identity could not be verified")
	}
	if who.Subject != subject {
		return errors.New("the remote account identity could not be verified")
	}
	return nil
}

type accountChoice struct {
	Label    string `json:"label"`
	Selector string `json:"selector"`
}

func accountSelector(id, identity string) string {
	digest := sha256.Sum256([]byte(id + "\x00" + identity))
	return "@" + base64.RawURLEncoding.EncodeToString(digest[:])
}

type controllerReply struct {
	target     accountTarget
	principal  accountPrincipal
	devices    []device
	Credential *rcp.Credentials `json:"credential,omitempty"`
	Event      string           `json:"event"`
	ComputerID string           `json:"computerId,omitempty"`
	Computers  []accountChoice  `json:"computers,omitempty"`
}

func controllerOperation(ctx context.Context, dir string, setup controllerSetup, current func() (accountPrincipal, error), open func(string) error) (controllerReply, error) {
	if setup.ClientID == "" || !trustedEndpoint(setup.Manager) || len(setup.Scopes) == 0 {
		return controllerReply{}, errors.New("remote access is missing its account configuration")
	}
	switch setup.Operation {
	case "claim":
		if !validSegment(setup.Code) {
			return controllerReply{}, errors.New("invalid invitation code")
		}
	case "client-credential", "target":
		if !validSegment(setup.ComputerID) {
			return controllerReply{}, errors.New("missing shared computer")
		}
	case "computers", "paired-computers":
	default:
		return controllerReply{}, errors.New("unknown account operation")
	}
	lock := flock.New(filepath.Join(dir, "rcp-controller.lock"))
	acquired, err := lock.TryLockContext(ctx, 100*time.Millisecond)
	if err != nil {
		return controllerReply{}, err
	}
	if !acquired {
		return controllerReply{}, errors.New("another authorization is in progress")
	}
	defer lock.Unlock()
	account, err := current()
	if err != nil {
		return controllerReply{}, err
	}
	if !trustedEndpoint(account.Issuer) || account.Subject == "" || account.Epoch == "" || account.Generation == 0 {
		return controllerReply{}, errors.New("sign in to Dim before claiming the invitation")
	}
	check := func() error {
		latest, err := current()
		if err != nil {
			return err
		}
		if account != latest {
			return errors.New("the signed-in Dim account changed")
		}
		return nil
	}
	path := filepath.Join(dir, "rcp-controller.json")
	var grant controllerGrant
	err = load(path, &grant)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return controllerReply{}, err
	}
	if err == nil && grant.Version != 1 {
		return controllerReply{}, errors.New("unsupported controller authorization format")
	}
	if err == nil && (grant.Token.Expiry.IsZero() || grant.Token.RefreshToken == "" || !strings.EqualFold(grant.Token.TokenType, "bearer")) {
		return controllerReply{}, errors.New("invalid stored remote authorization")
	}
	reuse := err == nil && grant.Account == account && grant.ClientID == setup.ClientID && grant.Manager == setup.Manager && slices.Equal(grant.Scopes, setup.Scopes)
	if !reuse && err == nil {
		if err = os.Remove(path); err != nil {
			return controllerReply{}, err
		}
	}
	ctx = oidc.ClientContext(ctx, accountIdentityClient())
	for {
		cached := reuse && grant.Pending == nil && grant.Token.Valid()
		if !cached {
			provider, err := oidc.NewProvider(ctx, account.Issuer)
			if err != nil {
				return controllerReply{}, identityError(err, "invalid account issuer")
			}
			ends := provider.Endpoint()
			if !trustedEndpoint(ends.AuthURL) || !trustedEndpoint(ends.TokenURL) || !trustedEndpoint(provider.UserInfoEndpoint()) {
				return controllerReply{}, errors.New("invalid account service endpoints")
			}
			ends.AuthStyle = oauth2.AuthStyleInParams
			config := oauth2.Config{ClientID: setup.ClientID, Endpoint: ends, RedirectURL: setup.Redirect, Scopes: append([]string{oidc.ScopeOpenID, "profile", "email"}, setup.Scopes...)}
			var token *oauth2.Token
			if reuse {
				source := &grant.Token
				if pending := grant.Pending; pending != nil {
					source = pending.Token.WithExtra(map[string]any{"id_token": pending.IDToken, "scope": pending.Scope})
				}
				token, err = config.TokenSource(ctx, source).Token()
				var refused *oauth2.RetrieveError
				if errors.As(err, &refused) && refused.ErrorCode == "invalid_grant" {
					if err = os.Remove(path); err != nil {
						return controllerReply{}, err
					}
					reuse = false
				} else if err != nil {
					return controllerReply{}, identityError(err, "remote authorization could not be refreshed")
				} else {
					if token != source {
						id, _ := token.Extra("id_token").(string)
						scope, _ := token.Extra("scope").(string)
						grant.Pending = &pendingControllerToken{*token, id, scope}
						if err = writeJSON(path, grant, replaceDurably); err != nil {
							return controllerReply{}, err
						}
					}
					if err = verifyControllerToken(ctx, provider, setup.ClientID, account.Subject, token, "", false, setup.Scopes); err != nil {
						if !temporaryAccountError(err) {
							if removeErr := os.Remove(path); removeErr != nil {
								return controllerReply{}, removeErr
							}
						}
						return controllerReply{}, err
					}
				}
			}
			if !reuse {
				if setup.Operation == "client-credential" || setup.Operation == "paired-computers" || setup.Operation == "target" {
					return controllerReply{}, errors.New("authorize this computer before reconnecting")
				}
				token, err = browserGrant(ctx, provider, config, account.Subject, setup.Scopes, open)
				if err != nil {
					return controllerReply{}, err
				}
			}
			if err = check(); err != nil {
				return controllerReply{}, err
			}
			if !strings.EqualFold(token.TokenType, "bearer") || token.Expiry.IsZero() || !token.Valid() {
				return controllerReply{}, errors.New("invalid remote authorization expiry")
			}
			grant = controllerGrant{Version: 1, Account: account, ClientID: setup.ClientID, Manager: setup.Manager, Scopes: setup.Scopes, Token: *token}
			if err = writeJSON(path, grant, replaceDurably); err != nil {
				return controllerReply{}, err
			}
		}
		if err = check(); err != nil {
			return controllerReply{}, err
		}
		op := accountOperation{Identity: setup.Identity, Action: setup.Operation, Manager: setup.Manager, AccessToken: grant.Token.AccessToken, Code: setup.Code, ComputerID: setup.ComputerID, Generation: setup.Generation}
		result, err := op.controllerReply(ctx, dir)
		if err == nil {
			if err = check(); err != nil {
				return controllerReply{}, err
			}
			result.principal = account
			return result, nil
		}
		var refusal managerRefusal
		if !cached || !errors.As(err, &refusal) || refusal.status != http.StatusUnauthorized {
			return controllerReply{}, err
		}
		grant.Token.Expiry = time.Now().Add(-time.Second)
	}
}

func (op accountOperation) controllerReply(ctx context.Context, dir string) (controllerReply, error) {
	if op.Action == "client-credential" {
		grant, err := accountCredential(ctx, dir, op)
		if err != nil {
			return controllerReply{}, err
		}
		return controllerReply{Event: "credential", Credential: &grant}, nil
	}
	if op.Action == "claim" {
		device, err := claimAccountInvitation(ctx, dir, op)
		return controllerReply{Event: "claimed", ComputerID: device.DeviceID}, err
	}
	key, err := deviceExchangeKey(dir)
	if err != nil {
		return controllerReply{}, err
	}
	if op.Action == "target" {
		target, err := op.accountTarget(ctx, installationID(key.PublicKey().Bytes()))
		return controllerReply{target: target}, err
	}
	hosts, err := op.computers(ctx, installationID(key.PublicKey().Bytes()))
	if err != nil {
		return controllerReply{}, err
	}
	sort.Slice(hosts, func(i, j int) bool { return hosts[i].ID < hosts[j].ID })
	devices := make([]device, len(hosts))
	for i, host := range hosts {
		devices[i] = device{Name: host.Name, Identity: installationID(host.HostKey), Verified: true, Routes: []route{{"rcp", host.ID}}}
	}
	labelDevices(devices)
	choices := make([]accountChoice, len(devices))
	for i, d := range devices {
		choices[i] = accountChoice{d.Label, accountSelector(hosts[i].ID, d.Identity)}
	}
	sort.SliceStable(choices, func(i, j int) bool { return choices[i].Label < choices[j].Label })
	return controllerReply{Event: "computers", Computers: choices, devices: devices}, nil
}

func controllerSession(ctx context.Context, dir string, input io.Reader, output io.Writer) error {
	dec := json.NewDecoder(input)
	dec.DisallowUnknownFields()
	enc := json.NewEncoder(output)
	var setup controllerSetup
	if err := dec.Decode(&setup); err != nil {
		return errors.New("invalid local controller configuration")
	}
	type event struct {
		Event string `json:"event"`
		URL   string `json:"url,omitempty"`
	}
	read := func() (accountPrincipal, error) {
		var principal accountPrincipal
		if err := enc.Encode(event{Event: "account"}); err != nil {
			return principal, err
		}
		err := dec.Decode(&principal)
		return principal, err
	}
	open := func(url string) error { return enc.Encode(event{Event: "browser", URL: url}) }
	reply, err := controllerOperation(ctx, dir, setup, read, open)
	if err != nil {
		return err
	}
	return enc.Encode(reply)
}
