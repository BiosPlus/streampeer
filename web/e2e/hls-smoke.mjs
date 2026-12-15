import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = path.resolve(__dirname, "..");
const DIST_DIR = path.join(WEB_ROOT, "dist");

const PASSPHRASE = "smoke-test-passphrase-2026";
const PBKDF2_ITERATIONS = 310_000;
const CRYPTO_VERSION_V3 = 0x03;

// Valid 1-second silent AAC-in-MPEG-TS segment (generated via ffmpeg -f lavfi -i anullsrc=r=44100:cl=mono -t 1 -c:a aac -b:a 32k -f mpegts)
const SILENT_TS_BASE64 =
  "R0AREABC8CUAAcEAAP8B/wAB/IAUSBIBBkZGbXBlZwlTZXJ2aWNlMDF3fEPK//////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////9HQAAQAACwDQABwQAAAAHwACqxBLL//////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////0dQABAAArASAAHBAADhAPAAD+EA8AC2m8DZ////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////R0EAMAdQAAB7DH4AAAABwADJgIAFIQAH2GH/8VBAA5/83gIATGF2YzYzLjI0LjEwMAAAAEAO//FQQAF//AAAIAf/8VBAAX/8AAAgB//xUEABf/wAACAH//FQQAF//AAAIAf/8VBAAX/8AAAgB//xUEABf/wAACAH//FQQAF//AAAIAf/8VBAAX/8AAAgB//xUEABf/wAACAH//FQQAF//AAAIAf/8VBAAX/8AAAgB//xUEABf/wAACAH//FHAQAxmAD/////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////UEABf/wAACAH//FQQAF//AAAIAf/8VBAAX/8AAAgB0dAABEAALANAAHBAAAAAfAAKrEEsv//////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////R1AAEQACsBIAAcEAAOEA8AAP4QDwALabwNn///////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////9HQQAyB1AAALxa/gAAAAHAALiAgAUhAAndm//xUEABf/wAACAH//FQQAF//AAAIAf/8VBAAX/8AAAgB//xUEABf/wAACAH//FQQAF//AAAIAf/8VBAAX/8AAAgB//xUEABf/wAACAH//FQQAF//AAAIAf/8VBAAX/8AAAgB//xUEABf/wAACAH//FQQAF//AAAIAf/8VBAAX/8AAAgB//xUEABf/wAACAH//FQQAF//AAAIAf/8VBAAX/8AEcBADOpAP///////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////wAgB//xUEABf/wAACAHR0AREQBC8CUAAcEAAP8B/wAB/IAUSBIBBkZGbXBlZwlTZXJ2aWNlMDF3fEPK//////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////9HQAASAACwDQABwQAAAAHwACqxBLL//////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////0dQABIAArASAAHBAADhAPAAD+EA8AC2m8DZ////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////////R0EANBpQAAD9qX4A/////////////////////////wAAAcAAl4CABSEAC+LV//FQQAF//AAAIAf/8VBAAX/8AAAgB//xUEABf/wAACAH//FQQAF//AAAIAf/8VBAAX/8AAAgB//xUEABf/wAACAH//FQQAF//AAAIAf/8VBAAX/8AAAgB//xUEABf/wAACAH//FQQAF//AAAIAf/8VBAAX/8AAAgB//xUEABf/wAACAH//FQQAF//AAAIAc=";

const MIME_TYPES = {
  ".html": "text/html; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".ico": "image/x-icon",
};

function createInviteV3({ originUrl, passphrase, rawPubKey }) {
  const salt = crypto.randomBytes(16);
  const iv = crypto.randomBytes(12);

  const masterKey = crypto.pbkdf2Sync(passphrase, salt, PBKDF2_ITERATIONS, 32, "sha256");
  const inviteKey = Buffer.from(
    crypto.hkdfSync("sha256", masterKey, salt, Buffer.from("streampeer-v1-invite"), 32)
  );
  const hlsMediaKey = Buffer.from(
    crypto.hkdfSync("sha256", masterKey, salt, Buffer.from("streampeer-v1-hls-aes128"), 16)
  );

  const header = Buffer.concat([Buffer.from([CRYPTO_VERSION_V3]), salt, iv, rawPubKey]);
  const cipher = crypto.createCipheriv("aes-256-gcm", inviteKey, iv);
  cipher.setAAD(header);
  const ciphertext = Buffer.concat([cipher.update(originUrl, "utf8"), cipher.final()]);
  const tag = cipher.getAuthTag();

  return {
    fragment: Buffer.concat([header, ciphertext, tag]).toString("base64url"),
    hlsMediaKey,
  };
}

function encryptSegmentAes128Cbc(plainBytes, keyBytes, sequence) {
  const iv = Buffer.alloc(16, 0);
  iv.writeUInt32BE(sequence, 12);
  const cipher = crypto.createCipheriv("aes-128-cbc", keyBytes, iv);
  return {
    encrypted: Buffer.concat([cipher.update(plainBytes), cipher.final()]),
    ivHex: iv.toString("hex"),
  };
}

function listenServer(server) {
  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      if (!addr || typeof addr === "string") {
        reject(new Error("Failed to bind ephemeral port"));
        return;
      }
      resolve(addr.port);
    });
  });
}

async function main() {
  if (!fs.existsSync(path.join(DIST_DIR, "index.html"))) {
    throw new Error(`Built viewer not found at ${DIST_DIR}. Run "npm run build" first.`);
  }

  let playwright;
  try {
    playwright = await import("playwright");
  } catch (err) {
    throw new Error(
      `Playwright is not installed (${err instanceof Error ? err.message : String(err)}). ` +
        `Install it with "npm install --no-save playwright && npx playwright install --with-deps chromium".`
    );
  }

  const { publicKey, privateKey } = crypto.generateKeyPairSync("ed25519");
  const jwk = publicKey.export({ format: "jwk" });
  if (!jwk.x) {
    throw new Error("Failed to export Ed25519 public key");
  }
  const rawPubKey = Buffer.from(jwk.x, "base64url");

  const plainSegment = Buffer.from(SILENT_TS_BASE64, "base64");
  const originRequests = [];
  let manifestText = "";
  let manifestSig = "";
  const encryptedSegments = new Map();

  const originServer = http.createServer((req, res) => {
    const reqPath = (req.url || "/").split("?")[0];
    originRequests.push(reqPath);

    res.setHeader("Access-Control-Allow-Origin", "*");
    res.setHeader("Access-Control-Allow-Methods", "GET, OPTIONS");
    res.setHeader(
      "Access-Control-Expose-Headers",
      "Content-Length, Content-Range, X-StreamPeer-Sig"
    );

    if (req.method === "OPTIONS") {
      res.writeHead(204);
      res.end();
      return;
    }

    if (reqPath === "/stream.m3u8") {
      res.writeHead(200, {
        "Content-Type": "application/vnd.apple.mpegurl",
        "Cache-Control": "no-store",
        "X-StreamPeer-Sig": manifestSig,
      });
      res.end(manifestText);
      return;
    }

    const segBuf = encryptedSegments.get(reqPath);
    if (segBuf) {
      res.writeHead(200, {
        "Content-Type": "video/mp2t",
        "Content-Length": String(segBuf.byteLength),
      });
      res.end(segBuf);
      return;
    }

    res.writeHead(404);
    res.end("Not Found");
  });

  const appServer = http.createServer((req, res) => {
    const reqPath = (req.url || "/").split("?")[0];
    const relPath = reqPath === "/" ? "index.html" : reqPath.replace(/^\/+/, "");
    const resolved = path.resolve(DIST_DIR, relPath);
    if (!resolved.startsWith(DIST_DIR) || !fs.existsSync(resolved) || fs.statSync(resolved).isDirectory()) {
      res.writeHead(404);
      res.end("Not Found");
      return;
    }
    const ext = path.extname(resolved);
    res.writeHead(200, {
      "Content-Type": MIME_TYPES[ext] || "application/octet-stream",
    });
    fs.createReadStream(resolved).pipe(res);
  });

  const originPort = await listenServer(originServer);
  const appPort = await listenServer(appServer);

  const originUrl = `http://127.0.0.1:${originPort}/stream.m3u8`;
  const { fragment, hlsMediaKey } = createInviteV3({
    originUrl,
    passphrase: PASSPHRASE,
    rawPubKey,
  });

  const lines = [
    "#EXTM3U",
    "#EXT-X-VERSION:3",
    "#EXT-X-TARGETDURATION:2",
    "#EXT-X-MEDIA-SEQUENCE:1",
  ];
  for (let seq = 1; seq <= 3; seq += 1) {
    const { encrypted, ivHex } = encryptSegmentAes128Cbc(plainSegment, hlsMediaKey, seq);
    const segName = `seg_${String(seq).padStart(5, "0")}.ts`;
    encryptedSegments.set(`/${segName}`, encrypted);
    lines.push(`#EXT-X-KEY:METHOD=AES-128,URI="streampeer://local",IV=0x${ivHex}`);
    lines.push("#EXTINF:1.000,");
    lines.push(segName);
  }
  lines.push("#EXT-X-ENDLIST");
  manifestText = `${lines.join("\n")}\n`;
  manifestSig = crypto.sign(null, Buffer.from(manifestText), privateKey).toString("base64url");

  let browser;
  try {
    browser = await playwright.chromium.launch({ headless: true });
    const context = await browser.newContext();
    const page = await context.newPage();

    const pageErrors = [];
    const consoleLogs = [];
    const forbiddenRequests = [];
    const failedOriginResponses = [];

    page.on("pageerror", (err) => {
      pageErrors.push(err.message);
    });
    page.on("console", (msg) => {
      if (msg.type() === "error" || msg.type() === "warning") {
        consoleLogs.push(`[${msg.type()}] ${msg.text()}`);
      }
    });
    page.on("request", (req) => {
      const url = req.url();
      if (url.includes("streampeer.key") || url.startsWith("streampeer://")) {
        forbiddenRequests.push(url);
      }
    });
    page.on("response", (res) => {
      if (res.url().startsWith(`http://127.0.0.1:${originPort}`) && res.status() >= 400) {
        failedOriginResponses.push(`${res.status()} ${res.url()}`);
      }
    });

    await page.goto(`http://127.0.0.1:${appPort}/#${fragment}`, {
      waitUntil: "domcontentloaded",
    });

    await page.waitForSelector("#passphrase-input", { state: "visible", timeout: 15_000 });
    await page.fill("#passphrase-input", PASSPHRASE);
    await page.click('button:has-text("Unlock Stream")');

    // Wait for player mount + Ed25519 verification + AES-128 decryption + MSE buffering
    try {
      await page.waitForFunction(
        () => {
          const video = document.querySelector("video");
          const statusEl = document.querySelector('main p[role="status"]');
          const statusText = statusEl?.textContent || "";
          const bufferedEnd =
            video && video.buffered && video.buffered.length > 0 ? video.buffered.end(0) : 0;
          return statusText.includes("Live —") && bufferedEnd > 0;
        },
        null,
        { timeout: 20_000 }
      );
    } catch (waitErr) {
      const diag = await page.evaluate(() => {
        const video = document.querySelector("video");
        const statusEl = document.querySelector('main p[role="status"]');
        return {
          statusText: statusEl?.textContent || "",
          hasVideo: Boolean(video),
          readyState: video?.readyState ?? null,
          networkState: video?.networkState ?? null,
          bufferedEnd:
            video && video.buffered && video.buffered.length > 0 ? video.buffered.end(0) : 0,
          errorCode: video?.error?.code ?? null,
          errorMessage: video?.error?.message ?? null,
        };
      });
      throw new Error(
        `${waitErr instanceof Error ? waitErr.message : String(waitErr)}\n` +
          `Diagnostics: ${JSON.stringify({ diag, originRequests, pageErrors, failedOriginResponses, consoleLogs }, null, 2)}`
      );
    }

    const outcome = await page.evaluate(() => {
      const video = document.querySelector("video");
      const statusEl = document.querySelector('main p[role="status"]');
      return {
        statusText: statusEl?.textContent || "",
        bufferedEnd:
          video && video.buffered && video.buffered.length > 0 ? video.buffered.end(0) : 0,
        errorCode: video?.error?.code ?? null,
      };
    });

    if (pageErrors.length > 0) {
      throw new Error(`Uncaught page errors: ${pageErrors.join("; ")}`);
    }
    if (forbiddenRequests.length > 0) {
      throw new Error(`Local key leaked to network: ${forbiddenRequests.join(", ")}`);
    }
    if (failedOriginResponses.length > 0) {
      throw new Error(`Origin HTTP failures: ${failedOriginResponses.join(", ")}`);
    }
    if (!originRequests.includes("/stream.m3u8")) {
      throw new Error(`Expected /stream.m3u8 request, got: ${originRequests.join(", ")}`);
    }
    if (!originRequests.some((p) => /^\/seg_\d+\.ts$/.test(p))) {
      throw new Error(`Expected encrypted .ts segment request, got: ${originRequests.join(", ")}`);
    }
    if (outcome.errorCode !== null) {
      throw new Error(`Video element reported media error code ${outcome.errorCode}`);
    }

    console.log(
      `[e2e:smoke] PASS status="${outcome.statusText}" buffered=${outcome.bufferedEnd.toFixed(2)}s ` +
        `originRequests=${JSON.stringify(originRequests)}`
    );
  } finally {
    await browser?.close();
    originServer.close();
    appServer.close();
  }
}

main().catch((err) => {
  console.error("[e2e:smoke] FAIL:", err);
  process.exit(1);
});
