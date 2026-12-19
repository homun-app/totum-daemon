import { describe, expect, it } from "vitest";
import { MEASURE_EVENT, reportedHeight } from "./fit";

describe("l'altezza del popover (AD-069)", () => {
  it("si dichiara in pixel interi, per eccesso, e una misura che non lo è non si dichiara", () => {
    expect(reportedHeight(309)).toBe(309);
    expect(reportedHeight(308.25)).toBe(309);
    expect(reportedHeight(616)).toBe(616);
    for (const notAMeasure of [0, -4, Number.NaN, Number.POSITIVE_INFINITY]) {
      expect(reportedHeight(notAMeasure)).toBeNull();
    }
  });

  it("il processo la chiede su un evento con un nome suo", () => {
    // Lo stesso che scrive `popover::MEASURE` nel processo Rust.
    expect(MEASURE_EVENT).toBe("totum:measure");
  });
});
