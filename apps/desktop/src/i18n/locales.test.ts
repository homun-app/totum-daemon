import { describe, expect, it } from "vitest";
import english from "./locales/en.json";
import italian from "./locales/it.json";

type Messages = { [key: string]: string | Messages };
type Leaf = readonly [path: string, value: string];

// `{"popover":{"title":"Totum"}}` diventa `[["popover.title", "Totum"]]`.
function flatten(messages: Messages, prefix = ""): Leaf[] {
  return Object.entries(messages).flatMap(([key, value]) => {
    const path = prefix ? `${prefix}.${key}` : key;
    return typeof value === "string" ? [[path, value] as const] : flatten(value, path);
  });
}

function keyNames(messages: Messages): string[] {
  return Object.entries(messages).flatMap(([key, value]) =>
    typeof value === "string" ? [key] : [key, ...keyNames(value)],
  );
}

const englishLeaves = flatten(english);
const italianLeaves = flatten(italian);
const paths = (leaves: Leaf[]) => leaves.map(([path]) => path).sort();

describe("file di lingua", () => {
  it("hanno esattamente lo stesso insieme di chiavi", () => {
    expect(paths(italianLeaves)).toEqual(paths(englishLeaves));
  });

  it("non hanno valori vuoti", () => {
    for (const [path, value] of [...englishLeaves, ...italianLeaves]) {
      expect(value.trim(), path).not.toBe("");
    }
  });

  it("non hanno chiavi che contengono il separatore di i18next", () => {
    // `popover.daemon.status` è un percorso dentro al JSON: un punto dentro
    // a una chiave lo renderebbe ambiguo.
    const dotted = [...keyNames(english), ...keyNames(italian)].filter((key) => key.includes("."));
    expect(dotted).toEqual([]);
  });
});
