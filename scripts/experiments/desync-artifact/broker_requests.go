// Access requests. A client the broker does not know yet may ask once for
// access: the broker keeps the request (its key, a name it gives, its address
// and when), and an admin client admits or dismisses it from its page. Nothing
// else is served to an unknown client. Only the local client list
// (clients.json) takes requests; a broker under an access policy refuses them.
package main

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"net"
	"net/http"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
	"sync"
	"time"
)

type AccessRequest struct {
	Fingerprint string `json:"fingerprint"`
	Name        string `json:"name"`
	Address     string `json:"address"`
	First       string `json:"first"`
	Last        string `json:"last"`
	Count       int    `json:"count"`
}

type accessRequests struct {
	Requests []AccessRequest `json:"requests"`
}

const (
	maxRequests        = 50
	maxRequestsPerHost = 5
	requestLifetime    = 14 * 24 * time.Hour
	requestRefresh     = 2 * time.Minute
)

var (
	errAlreadyAdmitted = errors.New("this key is already admitted")
	errNameTaken       = errors.New("another client already has this name")
	errRequestsFull    = errors.New("the broker holds too many requests; ask its owner")
	errHostRequests    = errors.New("too many requests from this address; ask the broker's owner")
)

// requestHost is the address a request counts against: an IPv6 sender is
// counted by its /64, which one machine usually holds whole.
func requestHost(remote string) string {
	host, _, err := net.SplitHostPort(remote)
	if err != nil {
		host = remote
	}
	if ip := net.ParseIP(host); ip != nil && ip.To4() == nil {
		return (&net.IPNet{IP: ip.Mask(net.CIDRMask(64, 128)), Mask: net.CIDRMask(64, 128)}).String()
	}
	return host
}

var requestsMu sync.Mutex

var unsafeNameRunes = regexp.MustCompile(`[^A-Za-z0-9._-]+`)

func requestsPath(cfg *BrokerConfig) string { return filepath.Join(cfg.State, "access-requests.json") }

// requestName turns what a client calls itself into a client name.
func requestName(name string) string {
	name = strings.Trim(unsafeNameRunes.ReplaceAllString(name, "-"), "-._")
	if len(name) > 64 {
		name = name[:64]
	}
	if !brokerName.MatchString(name) {
		return "request"
	}
	return name
}

func peerFingerprint(r *http.Request) string {
	if r.TLS == nil || len(r.TLS.PeerCertificates) != 1 {
		return ""
	}
	h := sha256.Sum256(r.TLS.PeerCertificates[0].Raw)
	return hex.EncodeToString(h[:])
}

// loadRequests reads the requests, dropping expired ones. Callers hold requestsMu.
func loadRequests(cfg *BrokerConfig, now time.Time) accessRequests {
	var list accessRequests
	_ = readJSONFile(requestsPath(cfg), MiB, &list)
	kept := list.Requests[:0]
	for _, q := range list.Requests {
		if last, err := time.Parse(time.RFC3339, q.Last); err == nil && now.Sub(last) < requestLifetime {
			kept = append(kept, q)
		}
	}
	list.Requests = kept
	return list
}

// recordRequest keeps one request per key with the name and address it first
// came with, at most a few keys per address, and a bounded list: when it is
// full new keys are refused, so requests already there are never pushed out.
// A key asking again within a few minutes changes nothing.
func recordRequest(cfg *BrokerConfig, fingerprint, name, address string, now time.Time) error {
	requestsMu.Lock()
	defer requestsMu.Unlock()
	list := loadRequests(cfg, now)
	stamp := now.UTC().Format(time.RFC3339)
	for i := range list.Requests {
		q := &list.Requests[i]
		if q.Fingerprint != fingerprint {
			continue
		}
		if last, err := time.Parse(time.RFC3339, q.Last); err == nil && now.Sub(last) < requestRefresh {
			return nil
		}
		q.Last = stamp
		q.Count++
		return writeJSONFile(requestsPath(cfg), list)
	}
	fromHost := 0
	for _, q := range list.Requests {
		if q.Address == address {
			fromHost++
		}
	}
	if fromHost >= maxRequestsPerHost {
		return errHostRequests
	}
	if len(list.Requests) >= maxRequests {
		return errRequestsFull
	}
	list.Requests = append(list.Requests, AccessRequest{Fingerprint: fingerprint, Name: name, Address: address, First: stamp, Last: stamp, Count: 1})
	sort.SliceStable(list.Requests, func(i, j int) bool { return list.Requests[i].First > list.Requests[j].First })
	return writeJSONFile(requestsPath(cfg), list)
}

func dropRequest(cfg *BrokerConfig, fingerprint string) error {
	requestsMu.Lock()
	defer requestsMu.Unlock()
	list := loadRequests(cfg, time.Now())
	kept := list.Requests[:0]
	for _, q := range list.Requests {
		if q.Fingerprint != fingerprint {
			kept = append(kept, q)
		}
	}
	list.Requests = kept
	return writeJSONFile(requestsPath(cfg), list)
}

// pendingRequests lists the requests of keys not admitted yet.
func pendingRequests(cfg *BrokerConfig) []AccessRequest {
	requestsMu.Lock()
	list := loadRequests(cfg, time.Now()).Requests
	requestsMu.Unlock()
	admitted := map[string]bool{}
	if c, err := loadClients(cfg); err == nil {
		for _, client := range c.Clients {
			admitted[client.Fingerprint] = true
		}
	}
	pending := []AccessRequest{}
	for _, q := range list {
		if !admitted[q.Fingerprint] {
			pending = append(pending, q)
		}
	}
	return pending
}

// isAdmin reports whether the request comes from an admin client of the
// local client list.
func (a *admission) isAdmin(r *http.Request) bool {
	if a.cfg.Access != nil || !a.connected(r) {
		return false
	}
	device := peerFingerprint(r)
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

// accessRequest: POST /broker/v1/access-request {"name"} from a client the
// broker may not know yet.
func (s *brokerServer) accessRequest(w http.ResponseWriter, r *http.Request) {
	// A client the broker does not know gets a short read and no kept connection.
	w.Header().Set("Connection", "close")
	_ = http.NewResponseController(w).SetReadDeadline(time.Now().Add(10 * time.Second))
	device := peerFingerprint(r)
	if device == "" {
		brokerFail(w, 403, "client identity required")
		return
	}
	if s.gate.connected(r) {
		brokerWriteJSON(w, 200, map[string]string{"state": "admitted"})
		return
	}
	if s.cfg.Access != nil {
		brokerFail(w, 403, "this broker admits devices through its access policy; ask its operator")
		return
	}
	var req struct {
		Name string `json:"name"`
	}
	if json.NewDecoder(io.LimitReader(r.Body, 4096)).Decode(&req) != nil {
		brokerFail(w, 400, "invalid request")
		return
	}
	if err := recordRequest(s.cfg, device, requestName(req.Name), requestHost(r.RemoteAddr), time.Now()); err != nil {
		if errors.Is(err, errHostRequests) || errors.Is(err, errRequestsFull) {
			brokerFail(w, 429, err.Error())
		} else {
			brokerFail(w, 500, "the request could not be kept")
		}
		return
	}
	brokerWriteJSON(w, 200, map[string]string{"state": "requested", "fingerprint": device})
}

// decideAccess: POST /broker/v1/access {"action": "admit"|"dismiss",
// "fingerprint", "name"} from an admin client.
func (s *brokerServer) decideAccess(w http.ResponseWriter, r *http.Request) {
	if !s.gate.isAdmin(r) {
		brokerFail(w, 403, "only an admin client admits others")
		return
	}
	var req struct {
		Action      string `json:"action"`
		Fingerprint string `json:"fingerprint"`
		Name        string `json:"name"`
	}
	decoder := json.NewDecoder(io.LimitReader(r.Body, 4096))
	decoder.DisallowUnknownFields()
	if decoder.Decode(&req) != nil || !validHex(strings.ToLower(req.Fingerprint), 32) {
		brokerFail(w, 400, "invalid request")
		return
	}
	fingerprint := strings.ToLower(req.Fingerprint)
	switch req.Action {
	case "dismiss":
	case "admit":
		if !brokerName.MatchString(req.Name) {
			brokerFail(w, 400, "a name is 1..64 letters, digits, dot, dash or underscore")
			return
		}
		requestsMu.Lock()
		found := false
		for _, q := range loadRequests(s.cfg, time.Now()).Requests {
			found = found || q.Fingerprint == fingerprint
		}
		requestsMu.Unlock()
		if !found {
			brokerFail(w, 404, "no such request")
			return
		}
		unlock, err := clientsLock(s.cfg)
		if err != nil {
			brokerFail(w, 503, err.Error())
			return
		}
		_, err = changeClients(s.cfg, []string{"add", req.Name, fingerprint}, "refuse")
		unlock()
		switch {
		case errors.Is(err, errNameTaken), errors.Is(err, errAlreadyAdmitted):
			brokerFail(w, 409, err.Error())
			return
		case err != nil:
			brokerFail(w, 500, "the client list could not be changed")
			return
		}
	default:
		brokerFail(w, 400, "action is admit or dismiss")
		return
	}
	if err := dropRequest(s.cfg, fingerprint); err != nil {
		brokerFail(w, 500, err.Error())
		return
	}
	state := map[string]string{"admit": "admitted", "dismiss": "dismissed"}[req.Action]
	brokerWriteJSON(w, 200, map[string]string{"state": state, "fingerprint": fingerprint})
}

// requestsFor lists the pending requests to an admin client, and none to others.
func (s *brokerServer) requestsFor(r *http.Request) []AccessRequest {
	if !s.gate.isAdmin(r) {
		return []AccessRequest{}
	}
	return pendingRequests(s.cfg)
}
