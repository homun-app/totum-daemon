import { assert, describe, expect, it } from "vitest";
import i18n from "../i18n";
import { running, stopped } from "../daemon/fixtures";
import {
  CHECKED,
  NOW,
  available,
  checking,
  downloading,
  idle,
  installing,
  ready,
  unavailable,
} from "./fixtures";
import {
  checkedAgo,
  daemonMismatch,
  isPreRelease,
  megabytes,
  percent,
  working,
} from "./format";

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const t = i18n.t.bind(i18n);

describe("letture degli aggiornamenti", () => {
  it("l'ultimo controllo: mai, adesso, poi minuti, ore e giorni", () => {
    expect(checkedAgo(null, NOW, t)).toBe("never checked");
    expect(checkedAgo(NOW - 30_000, NOW, t)).toBe("checked just now");
    expect(checkedAgo(NOW, NOW, t)).toBe("checked just now");
    expect(checkedAgo(NOW - 59_999, NOW, t)).toBe("checked just now");
    // Nella lingua dell'interfaccia, con il plurale di i18next.
    expect(checkedAgo(NOW - MINUTE, NOW, t)).toBe("checked 1 minute ago");
    expect(checkedAgo(NOW - 10 * MINUTE, NOW, t)).toBe("checked 10 minutes ago");
    expect(checkedAgo(NOW - 59 * MINUTE, NOW, t)).toBe("checked 59 minutes ago");
    expect(checkedAgo(NOW - HOUR, NOW, t)).toBe("checked 1 hour ago");
    expect(checkedAgo(NOW - 3 * HOUR, NOW, t)).toBe("checked 3 hours ago");
    expect(checkedAgo(NOW - 24 * HOUR, NOW, t)).toBe("checked 1 day ago");
    expect(checkedAgo(NOW - 400 * 24 * HOUR, NOW, t)).toBe("checked 400 days ago");
    // Un istante nel futuro — l'orologio riportato indietro — non è negativo.
    expect(checkedAgo(NOW + HOUR, NOW, t)).toBe("checked just now");
  });

  it("l'avanzamento: la percentuale solo con la dimensione dichiarata, mai oltre il cento", () => {
    expect(percent(0, null)).toBeNull();
    expect(percent(50, 0)).toBeNull();
    expect(percent(0, 100)).toBe(0);
    expect(percent(13_631_488, 32_454_784)).toBe(42);
    expect(percent(150, 100)).toBe(100);
  });

  it("i megabyte con una decina, interi da cento", () => {
    expect(megabytes(0)).toBe("0.0 MB");
    expect(megabytes(1_048_576)).toBe("1.0 MB");
    expect(megabytes(12_884_901)).toBe("12.3 MB");
    expect(megabytes(104_857_600)).toBe("100 MB");
    expect(megabytes(150_994_944)).toBe("144 MB");
  });

  it("una versione con un pre-rilascio è di una Beta", () => {
    for (const version of ["0.1.0", "1.2.3", "1.2.3+build.7", "0.0.0"]) {
      expect(isPreRelease(version), version).toBe(false);
    }
    for (const version of ["0.1.0-beta.1", "1.0.0-rc.1", "2.0.0-alpha"]) {
      expect(isPreRelease(version), version).toBe(true);
    }
  });

  it("il daemon dice la sua versione soltanto se è in esecuzione e diversa", () => {
    expect(daemonMismatch(null, "0.1.0")).toBeNull();
    expect(daemonMismatch(stopped, "0.1.0")).toBeNull();
    expect(daemonMismatch(running(), "0.1.0")).toBeNull();
    expect(daemonMismatch(running(), "0.2.0")).toBe("0.1.0");
    expect(daemonMismatch({ ...running(), hubVersion: "0.2.0" }, "0.2.0")).toBeNull();
  });

  it("le fasi transitive", () => {
    expect(working(null)).toBe(false);
    expect(working(unavailable("notInstalled"))).toBe(false);
    expect(working(checking)).toBe(true);
    expect(working(downloading)).toBe(true);
    expect(working(available)).toBe(false);
    expect(working(ready())).toBe(false);
    expect(working(installing)).toBe(true);
    const quiet = idle();
    assert(quiet.state === "idle");
    expect(quiet.checkedAtMs).toBe(CHECKED);
  });
});
