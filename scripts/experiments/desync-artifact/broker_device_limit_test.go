package main

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// A job that holds a device past its limit (a script that died or never
// reached its cleanup) is ended as failed and its device released: by the
// next reservation, by a device listing and by the running broker.
func TestDeviceJobPastItsLimitIsEndedAndTheDeviceReleased(t *testing.T) {
	sweep := deviceSweepEvery
	deviceSweepEvery = 50 * time.Millisecond
	t.Cleanup(func() { deviceSweepEvery = sweep })
	f := newBrokerFixture(t, "store")
	f.cfg.Devices = []BrokerDevice{{Name: "console-a", Kind: "console", JobLimitMinutes: 30}, {Name: "phone-b", Kind: "mobile"}}
	quiet := func(args ...string) error {
		old := os.Stdout
		_, w, _ := os.Pipe()
		os.Stdout = w
		defer func() { w.Close(); os.Stdout = old }()
		return jobCommand(f.cfg, args)
	}
	// age moves a job's start into the past.
	age := func(id string, by time.Duration) {
		t.Helper()
		path := filepath.Join(jobsDir(f.cfg), id+".json")
		var j BrokerJob
		if err := readJSONFile(path, MiB, &j); err != nil {
			t.Fatal(err)
		}
		j.Started = time.Now().Add(-by).UTC().Format(time.RFC3339)
		if err := writeJSONFile(path, j); err != nil {
			t.Fatal(err)
		}
	}
	running := func(device string) BrokerJob {
		t.Helper()
		d, _ := f.cfg.device(device)
		s := readDevice(f.cfg, d)
		if s.State != "busy" {
			t.Fatalf("%s is not held: %+v", device, s)
		}
		var j BrokerJob
		if err := readJSONFile(filepath.Join(jobsDir(f.cfg), s.Job+".json"), MiB, &j); err != nil {
			t.Fatal(err)
		}
		return j
	}
	job := func(id string) BrokerJob {
		var j BrokerJob
		_ = readJSONFile(filepath.Join(jobsDir(f.cfg), id+".json"), MiB, &j)
		return j
	}

	if err := quiet("start", "smoke", "kind=test", "device=console-a", "limit_minutes=0"); err == nil || !strings.Contains(err.Error(), "limit_minutes") {
		t.Fatalf("a zero limit: %v", err)
	}
	// Within the device's limit the job keeps the device.
	if err := quiet("start", "smoke", "kind=test", "device=console-a"); err != nil {
		t.Fatal(err)
	}
	first := running("console-a")
	age(first.ID, 20*time.Minute)
	if err := quiet("start", "other", "kind=test", "device=console-a"); err == nil || !strings.Contains(err.Error(), "busy") {
		t.Fatalf("a job within its limit lost the device: %v", err)
	}
	// Past it, the next job gets the device and the first is failed with why.
	age(first.ID, 31*time.Minute)
	if err := quiet("start", "other", "kind=test", "device=console-a"); err != nil {
		t.Fatalf("a job past its limit kept the device: %v", err)
	}
	if j := job(first.ID); j.State != "failed" || !strings.Contains(j.Fields["message"], "limit of 30 minutes") {
		t.Fatalf("the overdue job %+v", j)
	}
	second := running("console-a")
	if err := quiet("finish", second.ID, "succeeded"); err != nil {
		t.Fatal(err)
	}

	// A job of the same holder (one agent account, two scripts) does not
	// take a device another of its jobs holds, nor does a reservation.
	if err := quiet("start", "first", "kind=test", "device=console-a", "by=agent"); err != nil {
		t.Fatal(err)
	}
	holding := running("console-a")
	if err := quiet("start", "second", "kind=test", "device=console-a", "by=agent"); err == nil || !strings.Contains(err.Error(), "in job "+holding.ID) {
		t.Fatalf("a second job of the same holder took the device: %v", err)
	}
	if _, err := changeDevice(f.cfg, "console-a", deviceChange{Action: "reserve", Holder: "agent", Minutes: 10}); err == nil {
		t.Fatal("a reservation of the same holder took over a job's device")
	}
	if j := running("console-a"); j.ID != holding.ID {
		t.Fatalf("the device moved to %s", j.ID)
	}
	if err := quiet("finish", holding.ID, "succeeded"); err != nil {
		t.Fatal(err)
	}

	// A job's own limit wins over the device's default of 240 minutes, and a
	// running job may move it.
	if err := quiet("start", "soak", "kind=test", "device=phone-b", "limit_minutes=10"); err != nil {
		t.Fatal(err)
	}
	soak := running("phone-b")
	age(soak.ID, 15*time.Minute)
	if err := quiet("update", soak.ID, "limit_minutes=600"); err != nil {
		t.Fatal(err)
	}
	if ended := endOverdueDeviceJobs(f.cfg); len(ended) != 0 {
		t.Fatalf("a job within its moved limit was ended: %v", ended)
	}
	if err := quiet("update", soak.ID, "limit_minutes=10"); err != nil {
		t.Fatal(err)
	}

	// The running broker ends it without anyone asking.
	f.start()
	deadline := time.Now().Add(5 * time.Second)
	d, _ := f.cfg.device("phone-b")
	for readDevice(f.cfg, d).State != "free" {
		if time.Now().After(deadline) {
			t.Fatalf("the broker kept an overdue job's device: %+v", readDevice(f.cfg, d))
		}
		time.Sleep(20 * time.Millisecond)
	}
	if j := job(soak.ID); j.State != "failed" || !strings.Contains(j.Fields["message"], "limit of 10 minutes on phone-b") {
		t.Fatalf("the overdue job %+v", j)
	}

	// A device held by a job that no longer exists is released.
	if err := quiet("start", "lost", "kind=test", "device=phone-b"); err != nil {
		t.Fatal(err)
	}
	lost := running("phone-b")
	if err := os.Remove(filepath.Join(jobsDir(f.cfg), lost.ID+".json")); err != nil {
		t.Fatal(err)
	}
	deadline = time.Now().Add(5 * time.Second)
	for readDevice(f.cfg, d).State != "free" {
		if time.Now().After(deadline) {
			t.Fatal("a device held by a missing job stayed held")
		}
		time.Sleep(20 * time.Millisecond)
	}
}

// A busy device shows how long its job has been silent and when the broker
// ends it, so a script that was killed by force shows up before its limit.
func TestBusyDeviceShowsHowLongItsJobHasBeenSilent(t *testing.T) {
	f := newBrokerFixture(t, "store")
	f.cfg.Devices = []BrokerDevice{{Name: "console-a", Kind: "console", JobLimitMinutes: 90}}
	old := os.Stdout
	_, w, _ := os.Pipe()
	os.Stdout = w
	err := jobCommand(f.cfg, []string{"start", "smoke", "kind=test", "device=console-a", "progress=40"})
	w.Close()
	os.Stdout = old
	if err != nil {
		t.Fatal(err)
	}
	d, _ := f.cfg.device("console-a")
	st := readDevice(f.cfg, d)
	path := filepath.Join(jobsDir(f.cfg), st.Job+".json")
	var j BrokerJob
	if err := readJSONFile(path, MiB, &j); err != nil {
		t.Fatal(err)
	}
	started := time.Now().Add(-50 * time.Minute).UTC()
	j.Started = started.Format(time.RFC3339)
	j.Updated = time.Now().Add(-35 * time.Minute).UTC().Format(time.RFC3339)
	if err := writeJSONFile(path, j); err != nil {
		t.Fatal(err)
	}
	holdingJob(f.cfg, d, &st)
	if st.JobSilentMinutes == nil || *st.JobSilentMinutes != 35 || st.JobUpdated != j.Updated || st.Progress != "40" {
		t.Fatalf("silence: %+v", st)
	}
	if want := started.Add(90 * time.Minute).Format(time.RFC3339); st.EndsBy != want {
		t.Fatalf("ends by %s, want %s", st.EndsBy, want)
	}
	// A finished job adds nothing.
	j.State = "failed"
	_ = writeJSONFile(path, j)
	free := readDevice(f.cfg, d)
	holdingJob(f.cfg, d, &free)
	if free.JobSilentMinutes != nil || free.EndsBy != "" {
		t.Fatalf("a finished job: %+v", free)
	}
}
