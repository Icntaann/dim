//go:build sharingmethodfixture

package main

import (
	"github.com/arcships/rutis-network/link/tcp"
	"github.com/arcships/rutis/go/rutis"
)

func init() {
	sharingMethods["test-tcp"] = sharingMethod{
		listen: func(host listenerHost) methodListener { return &fixtureListener{lanSharingListener{host: host}} },
		host:   endpointHost, endpoint: lanEndpoint, dial: connectLAN,
		plugins: []*rutis.Definition{tcp.Dial, tcp.Listen, registrationRow},
	}
}

type fixtureListener struct{ lanSharingListener }

func (l *fixtureListener) refresh(s settings) linkTypeStatus {
	return l.lanSharingListener.refresh(s).withConfig(struct {
		Profile string `json:"profile"`
	}{Profile: "test-tcp"})
}
