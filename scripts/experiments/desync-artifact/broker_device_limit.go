// A job that holds a device has a time limit: a script that dies, hangs or is
// pointed at the wrong configuration never finishes its job, and the device
// would stay held for everyone until a person noticed. The broker ends such a
// job as failed and releases its device.
package main

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"time"
)

// deviceJobLimitDefault (minutes) bounds a job on a device when neither the
// job (limit_minutes=) nor the device (job_limit_minutes) names a limit.
const deviceJobLimitDefault = 240

// deviceSweepEvery paces the running broker's check for jobs past their limit.
var deviceSweepEvery = time.Minute

// maxLimitMinutes is the longest limit a job or a device may name: a week.
const maxLimitMinutes = 7 * 24 * 60

// checkLimitField refuses a job's limit_minutes that is not 1..a week.
func checkLimitField(fields map[string]string) error {
	v, ok := fields["limit_minutes"]
	if !ok {
		return nil
	}
	if m, err := strconv.Atoi(v); err != nil || m < 1 || m > maxLimitMinutes {
		return fmt.Errorf("limit_minutes is a number of minutes, 1..%d", maxLimitMinutes)
	}
	return nil
}

// jobLimit is how long a job may hold its device.
func jobLimit(d *BrokerDevice, j BrokerJob) time.Duration {
	if m, err := strconv.Atoi(j.Fields["limit_minutes"]); err == nil && m > 0 {
		return time.Duration(m) * time.Minute
	}
	if d.JobLimitMinutes > 0 {
		return time.Duration(d.JobLimitMinutes) * time.Minute
	}
	return deviceJobLimitDefault * time.Minute
}

// endOverdueDeviceJobs ends every running job that has held its device past
// its limit and releases the device; a device still held by a job that has
// finished or no longer exists is released too. It returns the jobs it ended.
func endOverdueDeviceJobs(cfg *BrokerConfig) []string {
	var ended []string
	for i := range cfg.Devices {
		d := &cfg.Devices[i]
		s := readDevice(cfg, d)
		if s.State != "busy" || !jobID.MatchString(s.Job) {
			continue
		}
		path := filepath.Join(jobsDir(cfg), s.Job+".json")
		var j BrokerJob
		if err := readJSONFile(path, MiB, &j); err != nil {
			if _, statErr := os.Stat(path); errors.Is(statErr, os.ErrNotExist) {
				releaseJobDevice(cfg, d.Name, s.Job)
			}
			continue
		}
		if j.State != "running" {
			releaseJobDevice(cfg, d.Name, s.Job)
			continue
		}
		started, err := time.Parse(time.RFC3339, j.Started)
		limit := jobLimit(d, j)
		if err != nil || time.Since(started) < limit {
			continue
		}
		now := time.Now().UTC().Format(time.RFC3339)
		if j.Fields == nil {
			j.Fields = map[string]string{}
		}
		j.State, j.Updated, j.Finished = "failed", now, now
		j.Fields["message"] = fmt.Sprintf("ran past its limit of %d minutes on %s without finishing; the broker ended it and released the device",
			int(limit/time.Minute), d.Name)
		if writeJSONFile(path, j) != nil {
			continue
		}
		jobFreesDevice(cfg, j)
		ended = append(ended, j.ID)
	}
	return ended
}

// holdingJob adds to a busy device the running job that holds it: its
// progress, when it last reported, how long it has been silent and when the
// broker ends it.
func holdingJob(cfg *BrokerConfig, d *BrokerDevice, st *DeviceState) {
	if st.State != "busy" || !jobID.MatchString(st.Job) {
		return
	}
	var j BrokerJob
	if readJSONFile(filepath.Join(jobsDir(cfg), st.Job+".json"), MiB, &j) != nil || j.State != "running" {
		return
	}
	st.Progress = j.Fields["progress"]
	if t, err := time.Parse(time.RFC3339, j.Updated); err == nil {
		silent := int(time.Since(t) / time.Minute)
		st.JobUpdated, st.JobSilentMinutes = j.Updated, &silent
	}
	if t, err := time.Parse(time.RFC3339, j.Started); err == nil {
		st.EndsBy = t.Add(jobLimit(d, j)).UTC().Format(time.RFC3339)
	}
}

// releaseJobDevice releases a device if the job still holds it.
func releaseJobDevice(cfg *BrokerConfig, device, job string) {
	d, err := cfg.device(device)
	if err != nil {
		return
	}
	if s := readDevice(cfg, d); s.State == "busy" && s.Job == job {
		_, _ = changeDevice(cfg, device, deviceChange{Action: "release", Holder: s.Holder})
	}
}
