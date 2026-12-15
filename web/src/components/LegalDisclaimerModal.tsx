import { Scale } from "lucide-react";
import { Button } from "@streampeer/ui/components/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@streampeer/ui/components/dialog";

export interface LegalDisclaimerModalProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

export function LegalDisclaimerModal({
  open,
  onOpenChange,
}: LegalDisclaimerModalProps) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[85dvh] overflow-y-auto sm:max-w-xl">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Scale className="h-4 w-4 text-primary" />
            Legal &amp; Architecture Disclaimer
          </DialogTitle>
          <DialogDescription>
            Static client-side playback software &amp; zero-knowledge notice
          </DialogDescription>
        </DialogHeader>

        <div className="space-y-4 text-sm leading-relaxed text-muted-foreground">
          <section className="space-y-1.5">
            <h3 className="font-semibold text-foreground">
              Neutral Static Client-Side Software
            </h3>
            <p>
              <code className="text-foreground">streampeer.pages.dev</code> is a{" "}
              <strong className="text-foreground">
                100% static client-side HTML/JS/CSS application
              </strong>{" "}
              deployed on static hosting. It functions solely as neutral playback
              and WebRTC client software—analogous to open-source BitTorrent
              clients, VLC, or <code className="text-foreground">hls.js</code>.
            </p>
          </section>

          <section className="space-y-1.5">
            <h3 className="font-semibold text-foreground">
              Zero Hosted Content, Trackers, or Keys
            </h3>
            <ul className="list-disc space-y-1 pl-5">
              <li>
                Hosts <strong className="text-foreground">zero media content</strong>{" "}
                and <strong className="text-foreground">zero video/audio streams</strong>.
              </li>
              <li>
                Maintains{" "}
                <strong className="text-foreground">
                  zero stream indexes, directories, or catalogs
                </strong>
                .
              </li>
              <li>
                Operates{" "}
                <strong className="text-foreground">
                  zero BitTorrent/WebRTC trackers
                </strong>{" "}
                or centralized peer registries.
              </li>
              <li>
                Stores{" "}
                <strong className="text-foreground">
                  zero user accounts, session logs, or decryption keys
                </strong>
                —all invite decryption and WebCrypto key derivation run locally in
                browser RAM from URL{" "}
                <code className="text-foreground">#fragment</code> payloads that
                are never transmitted in HTTP requests to the static host.
              </li>
              <li>
                Has{" "}
                <strong className="text-foreground">
                  zero technical visibility into or control over
                </strong>{" "}
                what independent peers publish, request, or exchange over WebRTC
                data channels or private broadcaster origins.
              </li>
            </ul>
          </section>

          <section className="space-y-1.5">
            <h3 className="font-semibold text-foreground">
              Broadcaster &amp; Viewer Responsibility
            </h3>
            <p>
              <strong className="text-foreground">
                Broadcaster / Operator Responsibility:
              </strong>{" "}
              Anyone running a StreamPeer broadcaster node (
              <code className="text-foreground">streampeer-host</code>) or
              distributing <code className="text-foreground">#fragment</code>{" "}
              invite links and passphrases is solely responsible for ensuring
              they hold all necessary copyrights, broadcast rights, licenses, and
              permissions for any content they transmit, and for complying with
              all applicable laws in their jurisdiction.
            </p>
            <p>
              <strong className="text-foreground">Viewer Responsibility:</strong>{" "}
              Viewers connecting to a stream using an invite link and passphrase
              provided by a broadcaster do so at their own discretion and
              responsibility, and must comply with all applicable laws.
            </p>
            <p>
              <strong className="text-foreground">Neutral Software:</strong>{" "}
              StreamPeer authors and static-site hosts do not endorse, monitor,
              curate, or control any third-party streams and cannot inspect,
              moderate, or take down content transmitted between independent
              peers.
            </p>
          </section>
        </div>

        <DialogFooter>
          <Button type="button" onClick={() => onOpenChange(false)}>
            Close
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
