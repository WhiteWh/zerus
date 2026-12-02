// Deleting published generations from a client (the web face): only an admin
// client, or a contributor of the output's project under an access policy.
// The deletion runs under the publication lock and is recorded as a job.
package main

import (
	"encoding/json"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"time"
)

// startJob records a running job without printing.
func startJob(cfg *BrokerConfig, name string, fields map[string]string) (string, error) {
	if err := os.MkdirAll(jobsDir(cfg), 0700); err != nil {
		return "", err
	}
	id, err := newGenerationID(time.Now())
	if err != nil {
		return "", err
	}
	now := time.Now().UTC().Format(time.RFC3339)
	j := BrokerJob{ID: id, Name: name, State: "running", Started: now, Updated: now, Fields: fields}
	if err := writeJSONFile(filepath.Join(jobsDir(cfg), id+".json"), j); err != nil {
		return "", err
	}
	pruneJobs(cfg, 500)
	return id, nil
}

func (s *brokerServer) deleteGenerations(w http.ResponseWriter, r *http.Request, output string) {
	o, err := s.cfg.output(output)
	if err != nil {
		brokerFail(w, 404, "unknown output")
		return
	}
	if !s.gate.manageable(r, o) {
		brokerFail(w, 403, "this client may not delete published builds; the operator grants it")
		return
	}
	var req struct {
		Generation string `json:"generation"`
		Branch     string `json:"branch"`
	}
	decoder := json.NewDecoder(io.LimitReader(r.Body, 4096))
	decoder.DisallowUnknownFields()
	if decoder.Decode(&req) != nil || (req.Generation == "") == (req.Branch == "") {
		brokerFail(w, 400, "name either a generation or a branch")
		return
	}
	list, err := s.store.generations(output)
	if err != nil {
		brokerFail(w, 500, "generations unavailable")
		return
	}
	var targets []string
	for _, g := range list {
		if g.ID == req.Generation || (req.Branch != "" && branchOf(g) == req.Branch) {
			targets = append(targets, g.ID)
		}
	}
	if len(targets) == 0 {
		brokerFail(w, 404, "nothing to delete")
		return
	}
	fields := map[string]string{"kind": "delete", "output": output, "by": s.gate.caller(r)}
	if req.Branch != "" {
		fields["branch"] = req.Branch
	} else {
		fields["generation"] = req.Generation
	}
	id, err := startJob(s.cfg, "delete", fields)
	if err != nil {
		brokerFail(w, 500, "the broker could not record the deletion")
		return
	}
	go func() {
		unlock, err := storeLock(s.cfg, "", nil)
		if err != nil {
			_ = updateJob(s.cfg, id, "failed", map[string]string{"message": err.Error()})
			return
		}
		removed := 0
		for _, gid := range targets {
			if dropGeneration(s.store, output, gid) {
				removed++
			}
		}
		_, total, err := cleanStore(s.cfg, s.store)
		// The store is free again before the job reads as finished.
		unlock()
		result := map[string]string{"removed": itoa(removed), "store_size": gb(total)}
		if err != nil {
			result["message"] = "deleted; the store cleanup failed: " + err.Error()
		}
		state := "succeeded"
		if removed < len(targets) {
			state = "failed"
			result["message"] = "a generation was in use and stays until the next cleanup"
		}
		_ = updateJob(s.cfg, id, state, result)
	}()
	brokerWriteJSON(w, 202, map[string]any{"job": id, "generations": len(targets)})
}

func itoa(n int) string {
	b, _ := json.Marshal(n)
	return string(b)
}
