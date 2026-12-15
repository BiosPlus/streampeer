package rtmp

import (
	"context"
	"errors"
	"fmt"
	"io"
	"log"
	"os/exec"
	"path/filepath"
	"strings"
	"time"
)

// Options configures the local RTMP ingest and FFmpeg HLS remuxer.
type Options struct {
	FFmpegBin      string
	RTMPListen     string // e.g. "127.0.0.1:1935"
	AppPath        string // default "live"
	HLSDir         string
	KeyInfoPath    string
	SegmentTimeSec int // default 2
	ListSize       int // default 10
	Stderr         io.Writer
	RestartBackoff time.Duration // default 1s
}

// Remuxer supervises an FFmpeg RTMP listener that remuxes incoming OBS video
// with `-c copy` into AES-128 encrypted HLS segments on the RAM disk.
type Remuxer struct {
	opts Options
}

// NewRemuxer validates options and returns a Remuxer.
func NewRemuxer(opts Options) (*Remuxer, error) {
	if strings.TrimSpace(opts.RTMPListen) == "" {
		return nil, errors.New("RTMPListen is required")
	}
	if strings.TrimSpace(opts.HLSDir) == "" {
		return nil, errors.New("HLSDir is required")
	}
	if strings.TrimSpace(opts.KeyInfoPath) == "" {
		return nil, errors.New("KeyInfoPath is required")
	}
	if opts.FFmpegBin == "" {
		opts.FFmpegBin = "ffmpeg"
	}
	if opts.AppPath == "" {
		opts.AppPath = "live"
	}
	if opts.SegmentTimeSec <= 0 {
		opts.SegmentTimeSec = 2
	}
	if opts.ListSize <= 0 {
		opts.ListSize = 10
	}
	if opts.RestartBackoff <= 0 {
		opts.RestartBackoff = time.Second
	}
	return &Remuxer{opts: opts}, nil
}

// RTMPURL returns the RTMP listen URL passed to FFmpeg.
func (r *Remuxer) RTMPURL() string {
	app := strings.TrimPrefix(r.opts.AppPath, "/")
	return fmt.Sprintf("rtmp://%s/%s", r.opts.RTMPListen, app)
}

// BuildFFmpegArgs constructs the zero-transcode (`-c copy`) AES-128 HLS
// remuxing arguments for FFmpeg.
func (r *Remuxer) BuildFFmpegArgs() []string {
	segmentPattern := filepath.Join(r.opts.HLSDir, "seg_%05d.ts")
	manifestPath := filepath.Join(r.opts.HLSDir, "stream.m3u8")

	return []string{
		"-hide_banner",
		"-loglevel", "warning",
		"-listen", "1",
		"-i", r.RTMPURL(),
		"-c", "copy",
		"-map_metadata", "-1",
		"-fflags", "+bitexact",
		"-metadata", "service_provider=",
		"-metadata", "service_name=",
		"-f", "hls",
		"-hls_time", fmt.Sprintf("%d", r.opts.SegmentTimeSec),
		"-hls_list_size", fmt.Sprintf("%d", r.opts.ListSize),
		"-hls_flags", "delete_segments+independent_segments",
		"-hls_key_info_file", r.opts.KeyInfoPath,
		"-hls_segment_filename", segmentPattern,
		manifestPath,
	}
}

// Run starts the FFmpeg RTMP listener loop until ctx is cancelled.
// When an OBS broadcast ends and FFmpeg exits, Run automatically re-arms the
// listener so OBS can reconnect without restarting streampeer-host.
func (r *Remuxer) Run(ctx context.Context) error {
	if _, err := exec.LookPath(r.opts.FFmpegBin); err != nil {
		return fmt.Errorf("ffmpeg binary %q not found: %w", r.opts.FFmpegBin, err)
	}

	args := r.BuildFFmpegArgs()

	for {
		if ctx.Err() != nil {
			return nil
		}

		cmd := exec.CommandContext(ctx, r.opts.FFmpegBin, args...)
		if r.opts.Stderr != nil {
			cmd.Stderr = r.opts.Stderr
		}
		cmd.WaitDelay = 3 * time.Second

		log.Printf("rtmp: listening for OBS push on %s", r.RTMPURL())
		err := cmd.Run()

		if ctx.Err() != nil {
			return nil
		}

		if err != nil {
			log.Printf("rtmp: ffmpeg exited (%v); re-arming listener in %s", err, r.opts.RestartBackoff)
		} else {
			log.Printf("rtmp: stream ended cleanly; re-arming listener in %s", r.opts.RestartBackoff)
		}

		select {
		case <-ctx.Done():
			return nil
		case <-time.After(r.opts.RestartBackoff):
		}
	}
}
