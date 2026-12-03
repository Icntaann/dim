package main

import (
	"bytes"
	"crypto"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"encoding/base32"
	"errors"
	"time"
)

const secretSize = 24
const pinSize = 20

var encoding = base32.StdEncoding.WithPadding(base32.NoPadding)
var errCredential = errors.New("Pairing was reset. Generate a new code on the other computer.")

type identity struct {
	Seed   []byte `json:"seed"`
	Secret []byte `json:"secret"`
}

func randomBytes(n int) ([]byte, error) {
	b := make([]byte, n)
	_, err := rand.Read(b)
	return b, err
}

func newIdentity() (identity, error) {
	seed, err := randomBytes(ed25519.SeedSize)
	if err != nil {
		return identity{}, err
	}
	secret, err := randomBytes(secretSize)
	return identity{seed, secret}, err
}

func fingerprint(key ed25519.PublicKey) []byte {
	sum := sha256.Sum256(key)
	return sum[:pinSize]
}

var errPinMismatch = errors.New("pin-mismatch")

func verifyInstanceKey(public crypto.PublicKey, pin []byte) error {
	key, ok := public.(ed25519.PublicKey)
	if !ok || !bytes.Equal(fingerprint(key), pin) {
		return errPinMismatch
	}
	return nil
}

type credential struct {
	Pin    []byte `json:"pin"`
	Secret []byte `json:"secret"`
}

func (i identity) credential() credential {
	key := ed25519.NewKeyFromSeed(i.Seed)
	return credential{fingerprint(key.Public().(ed25519.PublicKey)), i.Secret}
}

func (i identity) certificate() (tls.Certificate, error) {
	if len(i.Seed) != ed25519.SeedSize || len(i.Secret) != secretSize {
		return tls.Certificate{}, errCredential
	}
	key := ed25519.NewKeyFromSeed(i.Seed)
	pub := key.Public().(ed25519.PublicKey)
	now := time.Now()
	cert := &x509.Certificate{
		DNSNames:  []string{lanServerName(fingerprint(pub))},
		NotBefore: now.Add(-time.Hour), NotAfter: now.AddDate(1, 0, 0),
		KeyUsage: x509.KeyUsageDigitalSignature, ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}
	der, err := x509.CreateCertificate(rand.Reader, cert, cert, pub, key)
	return tls.Certificate{Certificate: [][]byte{der}, PrivateKey: key}, err
}
