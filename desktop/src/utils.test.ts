import { afterEach, describe, expect, it } from "vitest";
import {
  buildFfmpegPipeCommand,
  buildRtmpUrl,
  formatBps,
  formatBytes,
  formatUptime,
  isTauriRuntime,
  pickMediaRecorderMimeType,
} from "./utils";

describe("desktop utils", () => {
  afterEach(() => {
    viCleanup();
  });

  function viCleanup() {
    Reflect.deleteProperty(globalThis, "window");
    Reflect.deleteProperty(globalThis, "MediaRecorder");
  }

  describe("formatBytes and formatBps", () => {
    it("formats non-positive and non-finite values safely", () => {
      expect(formatBytes(0)).toBe("0 B");
      expect(formatBytes(-10)).toBe("0 B");
      expect(formatBytes(Number.NaN)).toBe("0 B");
      expect(formatBytes(Number.POSITIVE_INFINITY)).toBe("0 B");
      expect(formatBps(0)).toBe("0 B/s");
      expect(formatBps(-5)).toBe("0 B/s");
      expect(formatBps(Number.NaN)).toBe("0 B/s");
    });

    it("formats bytes, KB, MB, GB, and TB consistently with shared formatter", () => {
      expect(formatBytes(512)).toBe("512 B");
      expect(formatBytes(1024)).toBe("1.0 KB");
      expect(formatBytes(Math.round(1.5 * 1024 * 1024))).toBe("1.5 MB");
      expect(formatBytes(Math.round(2.25 * 1024 ** 3))).toBe("2.25 GB");
      expect(formatBps(2048)).toBe("2.0 KB/s");
    });
  });

  describe("formatUptime", () => {
    it("formats invalid or zero durations as 00:00:00", () => {
      expect(formatUptime(0)).toBe("00:00:00");
      expect(formatUptime(-42)).toBe("00:00:00");
      expect(formatUptime(Number.NaN)).toBe("00:00:00");
    });

    it("formats hours, minutes, and seconds zero-padded", () => {
      expect(formatUptime(5)).toBe("00:00:05");
      expect(formatUptime(65)).toBe("00:01:05");
      expect(formatUptime(3661.9)).toBe("01:01:01");
    });
  });

  describe("RTMP helpers", () => {
    it("builds a loopback RTMP URL and falls back to port 11935 on invalid ports", () => {
      expect(buildRtmpUrl(1935)).toBe("rtmp://127.0.0.1:1935/live/stream");
      expect(buildRtmpUrl(1935.9)).toBe("rtmp://127.0.0.1:1935/live/stream");
      expect(buildRtmpUrl(0)).toBe("rtmp://127.0.0.1:11935/live/stream");
      expect(buildRtmpUrl(-1)).toBe("rtmp://127.0.0.1:11935/live/stream");
      expect(buildRtmpUrl(Number.NaN)).toBe("rtmp://127.0.0.1:11935/live/stream");
    });

    it("builds an FFmpeg FLV pipe command targeting the RTMP URL", () => {
      const cmd = buildFfmpegPipeCommand("rtmp://127.0.0.1:11935/live/stream");
      expect(cmd).toContain('-f flv "rtmp://127.0.0.1:11935/live/stream"');
      expect(cmd).toContain("-c:v libx264");
      expect(cmd).toContain("-c:a aac");
    });
  });

  describe("isTauriRuntime", () => {
    it("detects Tauri internals on window only when present", () => {
      expect(isTauriRuntime()).toBe(false);
      Object.defineProperty(globalThis, "window", {
        value: {},
        configurable: true,
      });
      expect(isTauriRuntime()).toBe(false);
      Object.defineProperty(globalThis, "window", {
        value: { __TAURI_INTERNALS__: {} },
        configurable: true,
      });
      expect(isTauriRuntime()).toBe(true);
    });
  });

  describe("pickMediaRecorderMimeType", () => {
    it("returns undefined when MediaRecorder is unavailable", () => {
      expect(pickMediaRecorderMimeType()).toBeUndefined();
    });

    it("picks the first supported candidate mime type", () => {
      Object.defineProperty(globalThis, "MediaRecorder", {
        value: {
          isTypeSupported: (mime: string) =>
            mime === "video/webm;codecs=vp9,opus",
        },
        configurable: true,
      });
      expect(pickMediaRecorderMimeType()).toBe("video/webm;codecs=vp9,opus");
    });
  });
});
