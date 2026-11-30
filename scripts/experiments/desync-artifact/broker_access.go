// Broker admission. With an "access" section the broker uses the host access
// contract (zerus-host-access-v1) that the executor uses: a device enrolled in
// the operator's current policy may connect, and reading an output needs the
// artifacts.read permission on the output's project. Without it, a local list
// of client certificate fingerprints admits clients to every output.
package main

import (
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"encoding/hex"
	"errors"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"sync"
	"time"
)

// BrokerAccess names the operator's policy file and the operator's SID. The
// broker's own account must not be able to write that policy.
type BrokerAccess struct {
	Policy   string `json:"policy"`
	Operator string `json:"operator"`
}

type brokerHighWater struct {
	Revision uint64 `json:"revision"`
	Digest   string `json:"digest"`
}

// admission re-reads the client list or the policy when it changes, so add,
// revoke and new policy revisions take effect without a restart.
type admission struct {
	cfg     *BrokerConfig
	host    string
	trust   policyTrust
	mu      sync.Mutex
	stamp   string
	allowed map[string]string
	policy  *AccessPolicy
	floor   brokerHighWater
	now     func() time.Time
}

func newAdmission(cfg *BrokerConfig, host string) (*admission, error) {
	a := &admission{cfg: cfg, host: host, now: time.Now}
	if cfg.Access == nil {
		return a, nil
	}
	token, err := serviceToken()
	if err != nil {
		return nil, err
	}
	trust, err := newPolicyTrust(cfg.Access.Operator, token)
	if err != nil {
		token.Close()
		return nil, fmt.Errorf("access operator: %w", err)
	}
	a.trust = trust
	return a, nil
}

func (a *admission) name(fingerprint string) (string, bool) {
	a.mu.Lock()
	defer a.mu.Unlock()
	stamp := ""
	if info, err := os.Stat(clientsPath(a.cfg)); err == nil {
		stamp = fmt.Sprintf("%d:%d", info.Size(), info.ModTime().UnixNano())
	}
	if a.allowed == nil || stamp != a.stamp {
		c, err := loadClients(a.cfg)
		if err != nil {
			return "", false
		}
		a.allowed = map[string]string{}
		for _, client := range c.Clients {
			a.allowed[client.Fingerprint] = client.Name
		}
		a.stamp = stamp
	}
	name, ok := a.allowed[fingerprint]
	return name, ok
}

// currentPolicy verifies the policy file and refuses a rollback or a
// replaced revision, in this process and across restarts.
func (a *admission) currentPolicy() (*AccessPolicy, error) {
	a.mu.Lock()
	defer a.mu.Unlock()
	data, err := readPolicyFile(a.cfg.Access.Policy, a.trust)
	if err != nil {
		return nil, err
	}
	digest := sumBytes(data)
	var policy *AccessPolicy
	if a.policy != nil && a.policy.Digest == digest {
		policy = a.policy
	} else if policy, err = verifyAccessPolicy(data, a.host); err != nil {
		return nil, err
	}
	markPath := filepath.Join(a.cfg.State, "access-high-water.json")
	var mark brokerHighWater
	if err := readJSONFile(markPath, 4096, &mark); err != nil && !os.IsNotExist(err) {
		return nil, accessCode("high-water-unreadable")
	}
	for _, floor := range []brokerHighWater{mark, a.floor} {
		if policy.Revision < floor.Revision {
			return nil, accessCode("policy-rollback")
		}
		if policy.Revision == floor.Revision && floor.Digest != "" && policy.Digest != floor.Digest {
			return nil, accessCode("policy-replaced")
		}
	}
	if policy.Revision > mark.Revision {
		if err := writeJSONFile(markPath, brokerHighWater{policy.Revision, policy.Digest}); err != nil {
			return nil, err
		}
	}
	a.policy = policy
	a.floor = brokerHighWater{policy.Revision, policy.Digest}
	return policy, nil
}

// handshake checks the client's certificate during the TLS handshake. With
// the local client list an unknown but well-formed client completes it, so
// it can ask for access; every request is then checked with verify, and an
// unknown client is served nothing but the access request.
func (a *admission) handshake(state tls.ConnectionState) error {
	if a.cfg.Access != nil {
		return a.verify(state)
	}
	if len(state.PeerCertificates) != 1 {
		return errors.New("client identity required")
	}
	leaf := state.PeerCertificates[0]
	roots := x509.NewCertPool()
	roots.AddCert(leaf)
	_, err := leaf.Verify(x509.VerifyOptions{Roots: roots, KeyUsages: []x509.ExtKeyUsage{x509.ExtKeyUsageClientAuth}, CurrentTime: time.Now()})
	return err
}

func (a *admission) verify(state tls.ConnectionState) error {
	if len(state.PeerCertificates) != 1 {
		return errors.New("client identity required")
	}
	leaf := state.PeerCertificates[0]
	roots := x509.NewCertPool()
	roots.AddCert(leaf)
	if _, err := leaf.Verify(x509.VerifyOptions{Roots: roots, KeyUsages: []x509.ExtKeyUsage{x509.ExtKeyUsageClientAuth}, CurrentTime: time.Now()}); err != nil {
		return err
	}
	h := sha256.Sum256(leaf.Raw)
	device := hex.EncodeToString(h[:])
	if a.cfg.Access == nil {
		if _, ok := a.name(device); !ok {
			return errors.New("client is not admitted")
		}
		return nil
	}
	policy, err := a.currentPolicy()
	if err != nil {
		return errors.New("access policy unavailable")
	}
	_, err = authorizeAccess(policy, device, uint64(a.now().Unix()), "capabilities", "")
	return err
}

// readable reports whether the request's device may read an output. It is
// checked on every request, so a revocation also ends open connections' use.
func (a *admission) readable(r *http.Request, o *BrokerOutput) bool {
	if r.TLS == nil || len(r.TLS.PeerCertificates) != 1 {
		return false
	}
	h := sha256.Sum256(r.TLS.PeerCertificates[0].Raw)
	device := hex.EncodeToString(h[:])
	if a.cfg.Access == nil {
		_, ok := a.name(device)
		return ok
	}
	policy, err := a.currentPolicy()
	if err != nil {
		return false
	}
	_, err = authorizeAccess(policy, device, uint64(a.now().Unix()), "artifacts.read", o.Project)
	return err == nil
}

// manageable reports whether the request's device may delete an output's
// generations: an admin client, or a contributor of the output's project.
func (a *admission) manageable(r *http.Request, o *BrokerOutput) bool {
	if r.TLS == nil || len(r.TLS.PeerCertificates) != 1 {
		return false
	}
	h := sha256.Sum256(r.TLS.PeerCertificates[0].Raw)
	device := hex.EncodeToString(h[:])
	if a.cfg.Access == nil {
		c, err := loadClients(a.cfg)
		if err != nil {
			return false
		}
		for _, client := range c.Clients {
			if client.Fingerprint == device {
				return client.Admin
			}
		}
		return false
	}
	policy, err := a.currentPolicy()
	if err != nil {
		return false
	}
	_, err = authorizeAccess(policy, device, uint64(a.now().Unix()), "jobs.control", o.Project)
	return err == nil
}

// caller names the request's client for the broker's journal.
func (a *admission) caller(r *http.Request) string {
	if r.TLS == nil || len(r.TLS.PeerCertificates) != 1 {
		return "unknown"
	}
	h := sha256.Sum256(r.TLS.PeerCertificates[0].Raw)
	device := hex.EncodeToString(h[:])
	if name, ok := a.name(device); ok {
		return name
	}
	return "device " + device[:12]
}

// connected reports whether the request's device is still admitted at all.
func (a *admission) connected(r *http.Request) bool {
	if r.TLS == nil {
		return false
	}
	return a.verify(*r.TLS) == nil
}
