package main

import (
	"bytes"
	"strings"
	"testing"
)

func TestVersionFlag(t *testing.T) {
	origVer, origCommit, origDate := version, commit, date
	t.Cleanup(func() {
		version, commit, date = origVer, origCommit, origDate
	})

	version = "0.2.0"
	commit = "abc1234"
	date = "2026-01-02T03:04:05Z"

	for _, flag := range []string{"-version", "--version"} {
		var buf bytes.Buffer
		if err := runWithOutput([]string{flag}, &buf); err != nil {
			t.Fatalf("runWithOutput(%q) failed: %v", flag, err)
		}
		out := strings.TrimSpace(buf.String())
		want := "streampeer-host 0.2.0 (commit=abc1234, date=2026-01-02T03:04:05Z)"
		if out != want {
			t.Fatalf("runWithOutput(%q) = %q, want %q", flag, out, want)
		}
	}
}

func TestHasVersionFlagStopsAtDoubleDash(t *testing.T) {
	if hasVersionFlag([]string{"--", "-version"}) {
		t.Fatal("expected -version after -- to be ignored")
	}
}
