/**
 * Frames for hqtui.com/apps. The capture script in the hqtui repository
 * imports this file and renders each frame through hqtui's own renderer:
 *
 *   bun apps/web/scripts/app-shots.ts ~/src/profullstack/sk33p
 *
 * sk33p is Rust, so its frames come from the binary itself: `sk33p snapshot
 * --json` renders the TUI headlessly with the Rust port and prints every cell
 * (glyph, fg, bg, attrs). Both ports share one colour encoding, so the cells
 * are repainted here unchanged. Set SK33P_BIN to use a binary other than
 * target/release/sk33p.
 */
import { execFileSync } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import type { Container } from "@profullstack/hqtui";

const here = dirname(fileURLToPath(import.meta.url));
const bin = process.env.SK33P_BIN ?? join(here, "..", "target", "release", "sk33p");

interface Snap {
  width: number;
  height: number;
  rows: [string, number, number, number][][];
}

function snap(width: number, height: number, at: string): Snap {
  const out = execFileSync(bin, ["snapshot", "--json", "--width", `${width}`, "--height", `${height}`, "--at", at], {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
  return JSON.parse(out) as Snap;
}

function frame(name: string, width: number, height: number, at: string) {
  return {
    name,
    width,
    height,
    draw({ ui }: { ui: Container }) {
      const s = snap(width, height, at);
      ui.draw((surface) => {
        s.rows.forEach((row, y) => {
          row.forEach(([ch, fg, bg, attrs], x) => {
            if (ch === "") return; // trailing half of a wide glyph
            surface.char(x, y, ch, { fg, bg, attrs });
          });
        });
      });
    },
  };
}

export const frames = [frame("sk33p", 118, 20, "D10")];
