package main

import (
	"context"
	"fmt"
	"io"
	"log"
	"os"
	"os/signal"
	"sync"
	"syscall"

	"github.com/BiosPlus/streampeer/host/internal/config"
	spcrypto "github.com/BiosPlus/streampeer/host/internal/crypto"
	"github.com/BiosPlus/streampeer/host/internal/hls"
	"github.com/BiosPlus/streampeer/host/internal/rtmp"
	"github.com/BiosPlus/streampeer/host/internal/server"
)

var (
	version = "dev"
	commit  = "none"
	date    = "unknown"
)

func versionString() string {
	return fmt.Sprintf("streampeer-host %s (commit=%s, date=%s)", version, commit, date)
}

func hasVersionFlag(args []string) bool {
	for _, arg := range args {
		if arg == "--" {
			break
		}
		if arg == "-version" || arg == "--version" {
			return true
		}
	}
	return false
}

func main() {
	if err := run(os.Args[1:]); err != nil {
		log.Fatalf("streampeer-host: %v", err)
	}
}

func run(args []string) error {
	return runWithOutput(args, os.Stdout)
}

func runWithOutput(args []string, stdout io.Writer) error {
	if hasVersionFlag(args) {
		_, err := fmt.Fprintln(stdout, versionString())
		return err
	}

	cfg, err := config.Load(args, os.Getenv)
	if err != nil {
		return err
	}

	salt, err := spcrypto.GenerateSalt()
	if err != nil {
		return err
	}

	manifestPub, manifestPriv, err := spcrypto.GenerateManifestSigner()
	if err != nil {
		return err
	}
	defer spcrypto.Zeroize(manifestPriv)

	fragment, keys, err := spcrypto.EncryptInviteV3(cfg.StreamPassword, salt, manifestPub, cfg.OriginManifestURL())
	if err != nil {
		return err
	}
	defer keys.Zeroize()
	spcrypto.Zeroize(keys.InviteKey)

	session, err := hls.PrepareSessionDir(cfg.HLSDir, keys.HLSMediaKey)
	if err != nil {
		return err
	}
	defer func() {
		if cerr := session.Cleanup(); cerr != nil {
			log.Printf("warning: failed to clean HLS_DIR: %v", cerr)
		}
	}()

	remuxer, err := rtmp.NewRemuxer(rtmp.Options{
		FFmpegBin:      cfg.FFmpegBin,
		RTMPListen:     cfg.RTMPListen,
		HLSDir:         session.Dir,
		KeyInfoPath:    session.KeyInfoPath,
		SegmentTimeSec: cfg.HLSSegmentTimeSec,
		ListSize:       cfg.HLSListSize,
		Stderr:         os.Stderr,
	})
	if err != nil {
		return err
	}

	originSrv, err := server.New(server.Options{
		ListenAddr:              cfg.HTTPListen,
		HLSDir:                  session.Dir,
		RateLimitSegmentsPerMin: cfg.RateLimitSegmentsPerMin,
		RateLimitBurst:          cfg.RateLimitBurst,
		ManifestSigner:          manifestPriv,
	})
	if err != nil {
		return err
	}

	printStartupBanner(cfg, fragment)

	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGINT, syscall.SIGTERM)
	defer stop()

	runCtx, cancel := context.WithCancel(ctx)
	defer cancel()

	var wg sync.WaitGroup
	errCh := make(chan error, 2)

	wg.Add(2)
	go func() {
		defer wg.Done()
		if err := originSrv.Run(runCtx); err != nil {
			errCh <- fmt.Errorf("http origin: %w", err)
			cancel()
		}
	}()

	go func() {
		defer wg.Done()
		if err := remuxer.Run(runCtx); err != nil {
			errCh <- fmt.Errorf("rtmp remuxer: %w", err)
			cancel()
		}
	}()

	<-runCtx.Done()
	log.Println("shutdown signal received; stopping services and wiping RAM-disk HLS directory...")
	wg.Wait()

	select {
	case err := <-errCh:
		return err
	default:
		return nil
	}
}

func printStartupBanner(cfg config.Config, fragment string) {
	fmt.Println("============================================================")
	fmt.Println("  StreamPeer Broadcaster Ready (Zero-Knowledge P2P HLS)")
	fmt.Println("============================================================")
	fmt.Printf("  OBS RTMP Ingest : rtmp://%s/live\n", cfg.RTMPListen)
	fmt.Printf("  HTTP Origin     : http://%s\n", cfg.HTTPListen)
	fmt.Printf("  RAM-Disk HLS    : %s (%d × %ds segments = %ds window)\n", cfg.HLSDir, cfg.HLSListSize, cfg.HLSSegmentTimeSec, cfg.HLSListSize*cfg.HLSSegmentTimeSec)
	fmt.Printf("  Rate Limit      : %d seg/min (burst %d) per IP\n", cfg.RateLimitSegmentsPerMin, cfg.RateLimitBurst)
	if cfg.PasswordWasGenerated {
		fmt.Printf("  Passphrase      : %s  (auto-generated)\n", cfg.StreamPassword)
	} else {
		fmt.Println("  Passphrase      : <configured via STREAM_PASSWORD>")
	}
	fmt.Println("------------------------------------------------------------")
	fmt.Printf("  Invite Link     : %s\n", cfg.InviteURL(fragment))
	fmt.Println("============================================================")
}
