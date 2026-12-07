// Devices a broker's tests use (consoles, test computers, phones): who holds
// one, for what, since when and until about when, so nobody takes a device
// while a test runs on it. Names, kinds and labels are configuration.
package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"time"

	"golang.org/x/sys/windows"
)

// BrokerDevice is one device in the broker's configuration.
type BrokerDevice struct {
	Name    string `json:"name"`
	Kind    string `json:"kind,omitempty"`  // console, computer, mobile, other
	Label   string `json:"label,omitempty"` // free text, e.g. the platform or model
	Project string `json:"project,omitempty"`
	Note    string `json:"note,omitempty"`
	// Serial, Address and Owner tell which physical device this is and whose:
	// several alike devices may share a network.
	Serial  string `json:"serial,omitempty"`
	Address string `json:"address,omitempty"`
	Owner   string `json:"owner,omitempty"`
	// Restricted ("ask first"): agents may use the device only with a
	// person's permission. A person lifts or restores it from the page.
	Restricted bool `json:"restricted,omitempty"`
	// Group lists alike devices together on the page (a console family).
	Group string `json:"group,omitempty"`
	// JobLimitMinutes: a job that holds the device longer is ended as failed
	// and the device released, unless the job names its own limit_minutes.
	JobLimitMinutes int `json:"job_limit_minutes,omitempty"`
}

// devicePolicy is a person's override of a device's restriction.
type devicePolicy struct {
	Restricted bool   `json:"restricted"`
	By         string `json:"by"`
	At         string `json:"at"`
}

// DeviceState is a device's current state.
type DeviceState struct {
	Name    string `json:"name"`
	Kind    string `json:"kind"`
	Label   string `json:"label,omitempty"`
	Note    string `json:"note,omitempty"`
	Serial  string `json:"serial,omitempty"`
	Address string `json:"address,omitempty"`
	Owner   string `json:"owner,omitempty"`
	// Restricted is the device's effective "ask first" mark.
	Restricted bool   `json:"restricted,omitempty"`
	PolicyBy   string `json:"policy_by,omitempty"`
	Group      string `json:"group,omitempty"`
	State      string `json:"state"` // free, busy, maintenance, offline
	Holder     string `json:"holder,omitempty"`
	Purpose    string `json:"purpose,omitempty"`
	Job        string `json:"job,omitempty"`
	Since      string `json:"since,omitempty"`
	Expected   string `json:"expected_end,omitempty"`
	Overdue    bool   `json:"overdue,omitempty"`
	Progress   string `json:"progress,omitempty"`
	// JobUpdated is the holding job's last start, update or finish, and
	// JobSilentMinutes how long ago that was: a script killed by force never
	// finishes its job, and its silence is the sign. EndsBy is when the broker
	// ends the job itself (its limit).
	JobUpdated       string `json:"job_updated,omitempty"`
	JobSilentMinutes *int   `json:"job_silent_minutes,omitempty"`
	EndsBy           string `json:"ends_by,omitempty"`
	Manage           bool   `json:"manage,omitempty"`
	Reserve          bool   `json:"reserve,omitempty"`
}

var deviceKinds = map[string]bool{"console": true, "computer": true, "mobile": true, "other": true}

func validateDevices(c *BrokerConfig) error {
	seen := map[string]bool{}
	for i := range c.Devices {
		d := &c.Devices[i]
		if !brokerName.MatchString(d.Name) || seen[strings.ToLower(d.Name)] {
			return fmt.Errorf("device name %q is invalid or repeated", d.Name)
		}
		seen[strings.ToLower(d.Name)] = true
		if d.Kind == "" {
			d.Kind = "other"
		}
		if !deviceKinds[d.Kind] || len(d.Group) > 60 || len(d.Label) > 80 || len(d.Note) > 200 || len(d.Serial) > 80 || len(d.Address) > 80 || len(d.Owner) > 80 {
			return fmt.Errorf("device %s: kind is console, computer, mobile or other", d.Name)
		}
		if d.JobLimitMinutes < 0 || d.JobLimitMinutes > maxLimitMinutes {
			return fmt.Errorf("device %s: job_limit_minutes is 0..%d", d.Name, maxLimitMinutes)
		}
		if c.Access != nil && d.Project != "" && !accessName(d.Project) {
			return fmt.Errorf("device %s: project is invalid", d.Name)
		}
	}
	return nil
}

func (c *BrokerConfig) device(name string) (*BrokerDevice, error) {
	for i := range c.Devices {
		if c.Devices[i].Name == name {
			return &c.Devices[i], nil
		}
	}
	return nil, fmt.Errorf("unknown device %q", name)
}

func devicePath(cfg *BrokerConfig, name string) string {
	return filepath.Join(cfg.State, "devices", name+".json")
}

func policyPath(cfg *BrokerConfig, name string) string {
	return filepath.Join(cfg.State, "devices", name+".policy.json")
}

func readDevice(cfg *BrokerConfig, d *BrokerDevice) DeviceState {
	s := DeviceState{State: "free"}
	_ = readJSONFile(devicePath(cfg, d.Name), 64*1024, &s)
	s.Name, s.Kind, s.Label, s.Note = d.Name, d.Kind, d.Label, d.Note
	s.Serial, s.Address, s.Owner, s.Group = d.Serial, d.Address, d.Owner, d.Group
	s.Restricted, s.PolicyBy = d.Restricted, ""
	var policy devicePolicy
	if readJSONFile(policyPath(cfg, d.Name), 4096, &policy) == nil {
		s.Restricted, s.PolicyBy = policy.Restricted, policy.By
	}
	if s.State == "" {
		s.State = "free"
	}
	if s.State == "busy" && s.Expected != "" {
		if t, err := time.Parse(time.RFC3339, s.Expected); err == nil && time.Now().After(t) {
			s.Overdue = true
		}
	}
	return s
}

// shortLock serializes device changes across the broker's processes.
func shortLock(path string) (func(), error) {
	name, err := windows.UTF16PtrFromString(path)
	if err != nil {
		return nil, err
	}
	deadline := time.Now().Add(15 * time.Second)
	for {
		h, err := windows.CreateFile(name, windows.GENERIC_READ|windows.GENERIC_WRITE, 0, nil, windows.OPEN_ALWAYS,
			windows.FILE_ATTRIBUTE_NORMAL|windows.FILE_FLAG_DELETE_ON_CLOSE, 0)
		if err == nil {
			return func() { windows.CloseHandle(h) }, nil
		}
		if time.Now().After(deadline) {
			return nil, errors.New("devices are busy being changed; try again")
		}
		time.Sleep(100 * time.Millisecond)
	}
}

type deviceChange struct {
	Action   string // reserve, release, maintenance, offline, free, restrict, allow
	Person   bool   // a person acting from the page (may use an ask-first device)
	Allowed  string // the person who allowed an agent to use an ask-first device
	Holder   string
	Purpose  string
	Job      string
	Minutes  int
	Force    bool // an admin's release of another holder's reservation
	Expected time.Time
}

var errDeviceBusy = errors.New("device is busy")

// changeDevice applies a change under the device lock and journals it.
func changeDevice(cfg *BrokerConfig, name string, c deviceChange) (DeviceState, error) {
	d, err := cfg.device(name)
	if err != nil {
		return DeviceState{}, err
	}
	if err := os.MkdirAll(filepath.Join(cfg.State, "devices"), 0700); err != nil {
		return DeviceState{}, err
	}
	// A job past its limit no longer keeps the device from a new holder.
	if c.Action == "reserve" {
		endOverdueDeviceJobs(cfg)
	}
	unlock, err := shortLock(filepath.Join(cfg.State, "devices", ".lock"))
	if err != nil {
		return DeviceState{}, err
	}
	defer unlock()
	s := readDevice(cfg, d)
	now := time.Now().UTC()
	switch c.Action {
	case "restrict", "allow":
		if !c.Force {
			return s, errors.New("only an admin changes whether agents must ask first")
		}
		policy := devicePolicy{Restricted: c.Action == "restrict", By: c.Holder, At: now.Format(time.RFC3339)}
		if err := writeJSONFile(policyPath(cfg, d.Name), policy); err != nil {
			return s, err
		}
		fields := map[string]string{"kind": "device", "device": d.Name, "action": c.Action, "by": c.Holder}
		if id, err := startJob(cfg, "device", fields); err == nil {
			_ = updateJob(cfg, id, "succeeded", nil)
		}
		return readDevice(cfg, d), nil
	case "reserve":
		if s.Restricted && !c.Person && c.Allowed == "" {
			return s, fmt.Errorf("%s is marked ask first: an agent uses it only with a person's permission; name who allowed it with allowed_by=NAME", d.Name)
		}
		// A device a job holds belongs to that job alone: another job, or a
		// reservation, of the same holder (one agent account running two
		// scripts) must not take it over, or both runs share the device.
		if s.State == "busy" && (s.Holder != c.Holder || (s.Job != "" && s.Job != c.Job)) {
			msg := fmt.Sprintf("%s: held by %s", errDeviceBusy, s.Holder)
			if s.Job != "" {
				msg += " in job " + s.Job
			}
			if s.Purpose != "" {
				msg += " for " + s.Purpose
			}
			if s.Expected != "" {
				msg += ", expected until " + s.Expected
			}
			return s, errors.New(msg)
		}
		if s.State == "maintenance" || s.State == "offline" {
			return s, fmt.Errorf("device is %s", s.State)
		}
		if s.State != "busy" || s.Holder != c.Holder || s.Since == "" {
			s.Since = now.Format(time.RFC3339)
		}
		s.State, s.Holder, s.Purpose, s.Job = "busy", c.Holder, c.Purpose, c.Job
		s.Expected = ""
		if !c.Expected.IsZero() {
			s.Expected = c.Expected.UTC().Format(time.RFC3339)
		} else if c.Minutes > 0 {
			s.Expected = now.Add(time.Duration(c.Minutes) * time.Minute).Format(time.RFC3339)
		}
	case "release":
		if s.State == "busy" && s.Holder != c.Holder && !c.Force {
			return s, fmt.Errorf("only %s or an admin may release it", s.Holder)
		}
		s = DeviceState{State: "free"}
	case "maintenance", "offline", "free":
		if !c.Force {
			return s, errors.New("only an admin changes a device's availability")
		}
		s = DeviceState{State: c.Action, Purpose: c.Purpose, Since: now.Format(time.RFC3339)}
		if c.Action == "free" {
			s = DeviceState{State: "free"}
		}
	default:
		return s, errors.New("unknown device action")
	}
	s.Name = d.Name
	if err := writeJSONFile(devicePath(cfg, d.Name), s); err != nil {
		return s, err
	}
	fields := map[string]string{"kind": "device", "device": d.Name, "action": c.Action, "by": c.Holder}
	if c.Purpose != "" {
		fields["purpose"] = c.Purpose
	}
	if c.Allowed != "" {
		fields["allowed_by"] = c.Allowed
	}
	if id, err := startJob(cfg, "device", fields); err == nil {
		_ = updateJob(cfg, id, "succeeded", nil)
	}
	return readDevice(cfg, d), nil
}

// ---- expected durations from earlier runs ----

func durationsPath(cfg *BrokerConfig) string { return filepath.Join(cfg.State, "durations.json") }

func recordDuration(cfg *BrokerConfig, job string, seconds float64) {
	var all map[string][]float64
	_ = readJSONFile(durationsPath(cfg), MiB, &all)
	if all == nil {
		all = map[string][]float64{}
	}
	list := append(all[job], seconds)
	if len(list) > 20 {
		list = list[len(list)-20:]
	}
	all[job] = list
	if len(all) > 500 {
		return
	}
	_ = writeJSONFile(durationsPath(cfg), all)
}

// expectedDuration is the median of a job's earlier runs, or zero.
func expectedDuration(cfg *BrokerConfig, job string) time.Duration {
	var all map[string][]float64
	_ = readJSONFile(durationsPath(cfg), MiB, &all)
	list := append([]float64(nil), all[job]...)
	if len(list) == 0 {
		return 0
	}
	sort.Float64s(list)
	return time.Duration(list[len(list)/2] * float64(time.Second))
}

// ---- command line ----

// deviceCommand: broker-device CONFIG list | reserve NAME [holder= purpose= minutes=]
// | release NAME [holder=] | maintenance|offline|free NAME [note=].
func deviceCommand(cfg *BrokerConfig, args []string) error {
	if len(args) == 1 && args[0] == "list" {
		endOverdueDeviceJobs(cfg)
		var list []DeviceState
		for i := range cfg.Devices {
			st := readDevice(cfg, &cfg.Devices[i])
			holdingJob(cfg, &cfg.Devices[i], &st)
			list = append(list, st)
		}
		if list == nil {
			list = []DeviceState{}
		}
		printJSON(list)
		return nil
	}
	if len(args) < 2 {
		return errors.New(brokerUsage)
	}
	opts, err := keyValues(args[2:])
	if err != nil {
		return err
	}
	minutes, _ := strconv.Atoi(opts["minutes"])
	holder := opts["holder"]
	if holder == "" {
		holder = "operator"
	}
	c := deviceChange{Action: args[0], Holder: holder, Purpose: opts["purpose"], Minutes: minutes, Force: true, Allowed: opts["allowed_by"]}
	if args[0] == "reserve" {
		c.Force = false
	}
	if n := opts["note"]; n != "" {
		c.Purpose = n
	}
	s, err := changeDevice(cfg, args[1], c)
	if err != nil {
		return err
	}
	printJSON(s)
	return nil
}

// ---- jobs hold devices ----

// jobTakesDevice reserves a job's device (fields["device"]) for the job, with
// the expected end from earlier runs of the same job.
func jobTakesDevice(cfg *BrokerConfig, id, name string, fields map[string]string) error {
	device := fields["device"]
	if device == "" {
		return nil
	}
	expected := time.Time{}
	if m, err := strconv.Atoi(fields["expected_minutes"]); err == nil && m > 0 {
		expected = time.Now().Add(time.Duration(m) * time.Minute)
	} else if d := expectedDuration(cfg, name); d > 0 {
		expected = time.Now().Add(d)
	}
	holder := fields["by"]
	if holder == "" {
		holder = "job " + name
	}
	purpose := name
	if fields["output"] != "" {
		purpose += " on " + fields["output"]
	}
	_, err := changeDevice(cfg, device, deviceChange{Action: "reserve", Holder: holder, Purpose: purpose, Job: id, Expected: expected, Allowed: fields["allowed_by"]})
	return err
}

// jobFreesDevice releases the device a finished job holds.
func jobFreesDevice(cfg *BrokerConfig, j BrokerJob) {
	if j.Fields["kind"] == "device" || j.Fields["kind"] == "delete" {
		return
	}
	if j.State == "succeeded" {
		if started, err := time.Parse(time.RFC3339, j.Started); err == nil {
			recordDuration(cfg, j.Name, time.Since(started).Seconds())
		}
	}
	device := j.Fields["device"]
	if device == "" {
		return
	}
	d, err := cfg.device(device)
	if err != nil {
		return
	}
	s := readDevice(cfg, d)
	if s.State == "busy" && s.Job == j.ID {
		_, _ = changeDevice(cfg, device, deviceChange{Action: "release", Holder: s.Holder})
	}
}

// ---- broker service ----

// devicesFor lists the devices with the caller's rights.
func (s *brokerServer) devicesFor(r *http.Request) []DeviceState {
	list := []DeviceState{}
	for i := range s.cfg.Devices {
		d := &s.cfg.Devices[i]
		st := readDevice(s.cfg, d)
		st.Reserve = s.gate.mayReserve(r, d)
		st.Manage = s.gate.manageDevice(r, d)
		holdingJob(s.cfg, d, &st)
		list = append(list, st)
	}
	return list
}

func (s *brokerServer) deviceAction(w http.ResponseWriter, r *http.Request, name string) {
	d, err := s.cfg.device(name)
	if err != nil {
		brokerFail(w, 404, "unknown device")
		return
	}
	var req struct {
		Action    string `json:"action"`
		Purpose   string `json:"purpose"`
		Minutes   int    `json:"minutes"`
		Agent     bool   `json:"agent,omitempty"`      // an agent or script, not a person on the page
		AllowedBy string `json:"allowed_by,omitempty"` // the person who let that agent use an ask-first device
	}
	decoder := json.NewDecoder(io.LimitReader(r.Body, 4096))
	decoder.DisallowUnknownFields()
	if decoder.Decode(&req) != nil || len(req.Purpose) > 200 || len(req.AllowedBy) > 64 || req.Minutes < 0 || req.Minutes > 7*24*60 {
		brokerFail(w, 400, "invalid device request")
		return
	}
	who := s.gate.caller(r)
	admin := s.gate.manageDevice(r, d)
	// The page acts for a person, who may use an ask-first device; an agent
	// needs the name of the person who allowed it.
	c := deviceChange{Action: req.Action, Holder: who, Purpose: req.Purpose, Minutes: req.Minutes, Force: admin,
		Person: !req.Agent, Allowed: req.AllowedBy}
	switch req.Action {
	case "restrict", "allow":
	case "reserve":
		if !s.gate.mayReserve(r, d) {
			brokerFail(w, 403, "this client may not reserve the device")
			return
		}
		c.Force = false
	case "release", "maintenance", "offline", "free":
	default:
		brokerFail(w, 400, "unknown device action")
		return
	}
	st, err := changeDevice(s.cfg, name, c)
	if err != nil {
		brokerFail(w, 409, err.Error())
		return
	}
	brokerWriteJSON(w, 200, st)
}

// mayReserve: any admitted client, or under a policy a member of the
// device's project.
func (a *admission) mayReserve(r *http.Request, d *BrokerDevice) bool {
	if a.cfg.Access == nil || d.Project == "" {
		return a.connected(r)
	}
	return a.readable(r, &BrokerOutput{Project: d.Project})
}

// manageDevice: an admin client, or a contributor of the device's project.
func (a *admission) manageDevice(r *http.Request, d *BrokerDevice) bool {
	return a.manageable(r, &BrokerOutput{Project: d.Project})
}
