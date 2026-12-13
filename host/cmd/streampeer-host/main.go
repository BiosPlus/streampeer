package main

import (
	"context"
	"fmt"
	"log"
	"os"
	"os/signal"
	"syscall"

	"github.com/BiosPlus/streampeer/host/internal/config"
	spcrypto "github.com/BiosPlus/streampeer/host/internal/crypto"
	"github.com/BiosPlus/streampeer/host/internal/hls"
	"github.com/BiosPlus/streampeer/host/internal/rtmp"
)

func main() {
	if err := run(os.Args[1:]); err != nil {
		log.Fatalf("streampeer-host: %v", err)
	}
}

func run(args []string) error {
	cfg, err := config.Load(args, os.Getenv)
	if err != nil {
		return err
	}

	salt, err := spcrypto.GenerateSalt()
	if err != nil {
		return err
	}

	fragment, keys, err := spcrypto.EncryptInvite(cfg.StreamPassword, salt, cfg.OriginManifestURL())
	if err != nil {
		return err
	}

	session, err := hls.PrepareSessionDir(cfg.HLSDir, keys.HLSMediaKey)
	if err != nil {
		return err
	}
	defer func() {
		if cerr := session.Cleanup(); cerr != nil {
			log.Printf("warning: failed to clean HLS_DIR: %v", cerr)
		}
	}()

	printStartupBanner(cfg, fragment)

	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGINT, syscall.SIGTERM)
	defer stop()

	remuxer, err := rtmp.NewRemuxer(rtmp.Options{
		FFmpegBin:   cfg.FFmpegBin,
		RTMPListen:  cfg.RTMPListen,
		HLSDir:      session.Dir,
		KeyInfoPath: session.KeyInfoPath,
		Stderr:      os.Stderr,
	})
	if err != nil {
		return err
	}

	errCh := make(chan error, 1)
	go func() {
		errCh <- remuxer.Run(ctx)
	}()

	select {
	case <-ctx.Done():
		log.Println("shutdown signal received; stopping remuxer and wiping RAM-disk HLS directory...")
		return <-errCh
	case err := <-errCh:
		return err
	}
}

func printStartupBanner(cfg config.Config, fragment string) {
	fmt.Println("============================================================")
	fmt.Println("  StreamPeer Broadcaster Ready (Zero-Knowledge P2P HLS)")
	fmt.Println("============================================================")
	fmt.Printf("  OBS RTMP Ingest : rtmp://%s/live\n", cfg.RTMPListen)
	fmt.Printf("  HTTP Origin     : http://%s\n", cfg.HTTPListen)
	fmt.Printf("  RAM-Disk HLS    : %s\n", cfg.HLSDir)
	if cfg.PasswordWasGenerated {
		fmt.Printf("  Passphrase      : %s  (auto-generated)\n", cfg.StreamPassword)
	} else {
		fmt.Println("  Passphrase      : <configured via STREAM_PASSWORD>")
	}
	fmt.Println("------------------------------------------------------------")
	fmt.Printf("  Invite Link     : %s\n", cfg.InviteURL(fragment))
	fmt.Println("============================================================")
}
