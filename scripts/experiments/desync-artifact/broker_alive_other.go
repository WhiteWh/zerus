//go:build !windows

package main

import (
	"os"
	"syscall"
	"time"
)

// processAlive reports whether the process still runs.
func processAlive(pid int) bool {
	err := syscall.Kill(pid, 0)
	return err == nil || err == syscall.EPERM
}

// waitProcess returns when the process ends: when this process is
// re-parented (its parent is gone) or the process no longer exists.
func waitProcess(pid int) {
	for {
		time.Sleep(2 * time.Second)
		if os.Getppid() != pid || !processAlive(pid) {
			return
		}
	}
}
