import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { ONLINE_ORDER_TOGGLE_SORTS, supportsOnlineOrderToggle } from "../sortDirection";

const app = readFileSync(join("src", "App.vue"), "utf8");

describe("online order-direction toggle fields", () => {
  it("binds the toolbar visibility to the selected online sort field, not its label", () => {
    expect(app).toContain(
      "const onlineShowOrderToggle = computed(() => supportsOnlineOrderToggle(onlineSort.value));",
    );
    expect(app).toContain(':order-labels="onlineShowOrderToggle ? onlineOrderLabels : null"');
  });

  it("only exposes the toggle for publish date and file size", () => {
    expect(ONLINE_ORDER_TOGGLE_SORTS).toEqual(["createDate", "fileSize"]);
    expect(supportsOnlineOrderToggle("createDate")).toBe(true);
    expect(supportsOnlineOrderToggle("fileSize")).toBe(true);
  });

  it.each([
    ["lastUpdate", false],
    ["popular", false],
    ["rating", false],
    ["recentpopular", false],
    ["modName", false],
    ["creatorName", false],
    ["unknown-sort", false],
  ])("hides the toggle for %s", (sort, expected) => {
    expect(supportsOnlineOrderToggle(sort)).toBe(expected);
  });
});
