import { beforeEach, describe, expect, it, vi } from "vitest";
import { flushPromises, mount } from "@vue/test-utils";

/**
 * 设置 → 缓存与存储：数据目录迁移的**预检闸门**。
 *
 * 验证范围（B 级，不替代 C 级实机验收）：
 * - 选完目录先调 `data_dir_precheck`，弹窗里能列出「将迁移的条目」「目标已有的同名冲突」；
 * - 有同名冲突时不渲染确认按钮，点任何东西都不会调 `migrate_data_dir`（前端不能绕过保护）；
 * - 源无 image_cache、目标有 → 显示接管风险警告；源里也有 → 走冲突流程，不显示接管警告；
 * - 预检本身失败（命令报错 / 路径非法）→ 不进弹窗，按错误提示处理，不默认「无冲突」。
 */

vi.mock("vue-i18n", async (importOriginal) => {
  const actual = await importOriginal<typeof import("vue-i18n")>();
  return {
    ...actual,
    useI18n: () => ({
      t: (key: string, params?: Record<string, unknown>) =>
        params ? `${key}(${Object.values(params).join(",")})` : key,
      locale: { value: "zh" },
    }),
  };
});

vi.mock("../../../format", () => ({
  msgText: (m: { key: string; params?: Record<string, unknown> } | null | undefined) =>
    m ? `${m.key}${m.params ? JSON.stringify(m.params) : ""}` : "",
  normalizeBackendError: (e: unknown) =>
    typeof e === "string" ? e : String((e as { message?: unknown })?.message ?? e),
}));

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

const openMock = vi.fn();
vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: (...args: unknown[]) => openMock(...args),
}));

import StorageTab from "../StorageTab.vue";

const VIEW = {
  path: "C:\\Users\\me\\AppData\\Roaming\\com.aoe2.modmanager",
  defaultPath: "C:\\Users\\me\\AppData\\Roaming\\com.aoe2.modmanager",
  isCustom: false,
  exists: true,
  totalBytes: 1024,
  imagesBytes: 0,
  legacy: false,
};

function precheck(overrides: Record<string, unknown> = {}) {
  return {
    sourcePath: VIEW.path,
    targetPath: "F:\\AoE2ModManagerData",
    movable: ["image_cache", "online_cache.json", "presets.json"],
    conflicts: [],
    targetOnly: [],
    targetOnlyItems: [],
    adoptImages: false,
    ready: true,
    problem: null,
    ...overrides,
  };
}

function mountTab() {
  return mount(StorageTab);
}

/** 点「迁移到新目录」按钮（文本在测试里是 i18n key） */
async function clickMigrate(wrapper: ReturnType<typeof mountTab>) {
  const button = wrapper
    .findAll("button")
    .find((b) => b.text().includes("settings.dataDirMigrate"));
  expect(button, "找不到迁移按钮").toBeTruthy();
  await button!.trigger("click");
  await flushPromises();
}

async function pickFolder(path = "F:\\AoE2ModManagerData") {
  openMock.mockResolvedValueOnce(path);
}

beforeEach(() => {
  invokeMock.mockReset();
  openMock.mockReset();
  invokeMock.mockImplementation(async (cmd: string) => {
    if (cmd === "data_dir_view") return VIEW;
    return null;
  });
});

describe("设置 → 缓存与存储：迁移预检", () => {
  it("先只读预检，再弹确认框，并列出将迁移的条目", async () => {
    const wrapper = mountTab();
    await flushPromises();
    await pickFolder();
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "data_dir_view") return VIEW;
      if (cmd === "data_dir_precheck") return precheck();
      return null;
    });

    await clickMigrate(wrapper);

    // 预检命令带上了用户选的目录
    expect(invokeMock).toHaveBeenCalledWith("data_dir_precheck", {
      newPath: "F:\\AoE2ModManagerData",
    });
    // 还没执行真正的迁移
    expect(invokeMock).not.toHaveBeenCalledWith("migrate_data_dir", expect.anything());

    const text = wrapper.text();
    expect(text).toContain("settings.dataDirConfirmTitle");
    expect(text).toContain("settings.dataDirPlanTitle(3)");
    expect(text).toContain("image_cache");
    expect(text).toContain("presets.json");
    // 没有冲突 → 确认按钮存在
    const actions = wrapper.findAll(".confirm-actions button");
    expect(actions).toHaveLength(2);

    // 点确认才真正执行迁移（且携带同一个目标目录）
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "data_dir_view") return VIEW;
      if (cmd === "migrate_data_dir") return { ...VIEW, path: "F:\\AoE2ModManagerData", isCustom: true };
      return null;
    });
    await actions[1].trigger("click");
    await flushPromises();
    expect(invokeMock).toHaveBeenCalledWith("migrate_data_dir", {
      newPath: "F:\\AoE2ModManagerData",
    });

    wrapper.unmount();
  });

  it("目标已有同名条目时只给关闭按钮，绝不调用迁移命令", async () => {
    const wrapper = mountTab();
    await flushPromises();
    await pickFolder();
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "data_dir_view") return VIEW;
      if (cmd === "data_dir_precheck")
        return precheck({
          ready: false,
          movable: ["image_cache", "online_cache.json"],
          conflicts: ["presets.json"],
          targetOnly: [],
        });
      return null;
    });

    await clickMigrate(wrapper);

    const text = wrapper.text();
    expect(text).toContain("settings.dataDirConflictTitle");
    expect(text).toContain("settings.dataDirConflictHint");
    expect(text).toContain("settings.dataDirConflictListTitle");
    expect(text).toContain("presets.json");
    // 被拒时不再展示「将迁移」清单，避免让用户以为还会搬一部分
    expect(text).not.toContain("settings.dataDirPlanTitle");

    // 只剩左按钮（关闭），点它不会触发迁移
    const actions = wrapper.findAll(".confirm-actions button");
    expect(actions).toHaveLength(1);
    expect(actions[0].text()).toBe("common.close");
    await actions[0].trigger("click");
    await flushPromises();
    expect(invokeMock).not.toHaveBeenCalledWith("migrate_data_dir", expect.anything());
    // 弹窗关闭后不残留预检结果（下次重新预检）
    expect(wrapper.find(".confirm-modal").exists()).toBe(false);

    wrapper.unmount();
  });

  it("源没有 image_cache、目标有时显示接管风险警告", async () => {
    const wrapper = mountTab();
    await flushPromises();
    await pickFolder();
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "data_dir_view") return VIEW;
      if (cmd === "data_dir_precheck")
        return precheck({
          adoptImages: true,
          targetOnly: ["image_cache"],
          targetOnlyItems: [{ name: "image_cache", kind: "cache" }],
          movable: ["online_cache.json"],
        });
      return null;
    });

    await clickMigrate(wrapper);

    const text = wrapper.text();
    expect(text).toContain("settings.dataDirAdoptImages");
    expect(text).toContain("settings.dataDirAdoptTitle");
    expect(text).toContain("settings.dataDirTargetOnlyTitle");
    // 仍然允许迁移（不是拒绝，只是提醒）
    expect(wrapper.findAll(".confirm-actions button")).toHaveLength(2);

    wrapper.unmount();
  });

  it("缓存分类与接管提示是两件事：目标只有在线缓存时不给接管提示", async () => {
    const wrapper = mountTab();
    await flushPromises();
    await pickFolder();
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "data_dir_view") return VIEW;
      if (cmd === "data_dir_precheck")
        return precheck({
          movable: ["image_cache"],
          adoptImages: false, // 目标没有 image_cache 目录
          targetOnly: ["online_cache.json", "translation_cache.json"],
          targetOnlyItems: [
            { name: "online_cache.json", kind: "cache" },
            { name: "translation_cache.json", kind: "cache" },
          ],
        });
      return null;
    });

    await clickMigrate(wrapper);

    const text = wrapper.text();
    // 缓存分类照旧展示说明
    expect(text).toContain("settings.dataDirKeepTitleCache");
    expect(text).toContain("online_cache.json");
    // 但没有 image_cache 接管风险，就不许出现接管提示
    expect(text).not.toContain("settings.dataDirAdoptImages");
    expect(text).not.toContain("settings.dataDirAdoptTitle");

    wrapper.unmount();
  });

  it("弹窗内分区顺序固定：迁移计划 → 目标已有数据 → 图片缓存接管提示", async () => {
    const wrapper = mountTab();
    await flushPromises();
    await pickFolder();
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "data_dir_view") return VIEW;
      if (cmd === "data_dir_precheck")
        return precheck({
          movable: ["online_cache.json", "user_data.json"],
          adoptImages: true,
          targetOnly: ["image_cache", "presets.json"],
          targetOnlyItems: [
            { name: "image_cache", kind: "cache" },
            { name: "presets.json", kind: "userData" },
          ],
        });
      return null;
    });

    await clickMigrate(wrapper);

    const text = wrapper.text();
    const plan = text.indexOf("settings.dataDirPlanTitle");
    const targetOnly = text.indexOf("settings.dataDirTargetOnlyTitle");
    const adopt = text.indexOf("settings.dataDirAdoptTitle");
    expect(plan).toBeGreaterThanOrEqual(0);
    expect(targetOnly).toBeGreaterThan(plan);
    expect(adopt).toBeGreaterThan(targetOnly);
    // 用户数据分组排在缓存分组前面（高风险优先）
    const userGroup = text.indexOf("settings.dataDirKeepTitleUserData");
    const cacheGroup = text.indexOf("settings.dataDirKeepTitleCache");
    expect(userGroup).toBeGreaterThan(targetOnly);
    expect(cacheGroup).toBeGreaterThan(userGroup);

    wrapper.unmount();
  });

  it("目标已有条目按分类分组展示，用户数据排在最前并各自给出风险说明", async () => {
    const wrapper = mountTab();
    await flushPromises();
    await pickFolder();
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "data_dir_view") return VIEW;
      if (cmd === "data_dir_precheck")
        return precheck({
          movable: ["online_cache.json"],
          targetOnly: [
            "backups",
            "user_data.json",
            "presets.json",
            "download_queue.json",
            "mod_metadata.json",
          ],
          targetOnlyItems: [
            { name: "backups", kind: "backup" },
            { name: "user_data.json", kind: "userData" },
            { name: "presets.json", kind: "userData" },
            { name: "download_queue.json", kind: "runState" },
            { name: "mod_metadata.json", kind: "config" },
          ],
        });
      return null;
    });

    await clickMigrate(wrapper);

    const text = wrapper.text();
    // 总标题不再宣称「不迁移也不删除」，而是明确会被软件使用
    expect(text).toContain("settings.dataDirTargetOnlyTitle");
    expect(text).toContain("settings.dataDirTargetOnlyHint");

    // 四类各成一组，顺序：用户数据 → 备份 → 运行状态 → 配置
    // （分组必须在确认弹窗内部渲染，不能只在设置页面上）
    expect(wrapper.find(".confirm-modal .confirm-extra .dd-group").exists()).toBe(true);
    const groups = wrapper.findAll(".confirm-modal .dd-group");
    expect(groups).toHaveLength(4);
    expect(groups[0].text()).toContain("settings.dataDirKeepTitleUserData");
    expect(groups[0].text()).toContain("user_data.json");
    expect(groups[0].text()).toContain("presets.json");
    expect(groups[0].text()).toContain("settings.dataDirKeepNoteUserData");
    // 每个分组只装自己那一类的条目，不能互相串
    expect(groups[0].text()).not.toContain("backups");
    expect(groups[0].text()).not.toContain("download_queue.json");
    expect(groups[1].text()).toContain("settings.dataDirKeepTitleBackup");
    expect(groups[1].text()).toContain("backups");
    expect(groups[1].text()).not.toContain("mod_metadata.json");
    expect(groups[2].text()).toContain("settings.dataDirKeepTitleRunState");
    expect(groups[2].text()).toContain("download_queue.json");
    expect(groups[2].text()).not.toContain("presets.json");
    expect(groups[3].text()).toContain("settings.dataDirKeepTitleConfig");
    expect(groups[3].text()).toContain("mod_metadata.json");
    // 每类都带自己的说明，不能只堆文件名
    expect(text).toContain("settings.dataDirKeepNoteBackup");
    expect(text).toContain("settings.dataDirKeepNoteRunState");
    expect(text).toContain("settings.dataDirKeepNoteConfig");
    // 分类展示不影响迁移放行
    expect(wrapper.findAll(".confirm-actions button")).toHaveLength(2);

    wrapper.unmount();
  });

  it("分类完全按后端给的 kind 分组，前端不猜文件名", async () => {
    const wrapper = mountTab();
    await flushPromises();
    await pickFolder();
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "data_dir_view") return VIEW;
      if (cmd === "data_dir_precheck")
        return precheck({
          movable: ["online_cache.json"],
          // 故意把 online_cache.json 标成 userData：分组必须听后端的
          targetOnly: ["online_cache.json"],
          targetOnlyItems: [{ name: "online_cache.json", kind: "userData" }],
        });
      return null;
    });

    await clickMigrate(wrapper);

    const groups = wrapper.findAll(".dd-group");
    expect(groups).toHaveLength(1);
    expect(groups[0].text()).toContain("settings.dataDirKeepTitleUserData");
    expect(groups[0].text()).toContain("online_cache.json");
    expect(wrapper.text()).not.toContain("settings.dataDirKeepTitleCache");

    wrapper.unmount();
  });

  it("源和目标都有 image_cache 时走冲突流程，不显示接管警告", async () => {
    const wrapper = mountTab();
    await flushPromises();
    await pickFolder();
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "data_dir_view") return VIEW;
      if (cmd === "data_dir_precheck")
        return precheck({ ready: false, conflicts: ["image_cache"], movable: ["online_cache.json"] });
      return null;
    });

    await clickMigrate(wrapper);

    const text = wrapper.text();
    expect(text).toContain("settings.dataDirConflictListTitle");
    expect(text).not.toContain("settings.dataDirAdoptImages");
    expect(text).not.toContain("settings.dataDirTargetOnlyTitle");
    expect(wrapper.findAll(".confirm-actions button")).toHaveLength(1);

    wrapper.unmount();
  });

  it("路径级预检问题（同目录 / 非法路径）在弹窗里明确显示，且不能确认", async () => {
    const wrapper = mountTab();
    await flushPromises();
    await pickFolder();
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "data_dir_view") return VIEW;
      if (cmd === "data_dir_precheck")
        return precheck({ ready: false, problem: "aoe2mm:err:dataDir.nestedWithCurrent" });
      return null;
    });

    await clickMigrate(wrapper);

    expect(wrapper.text()).toContain("aoe2mm:err:dataDir.nestedWithCurrent");
    expect(wrapper.findAll(".confirm-actions button")).toHaveLength(1);

    wrapper.unmount();
  });

  it("预检命令本身失败时不进弹窗，给出错误提示", async () => {
    const wrapper = mountTab();
    await flushPromises();
    await pickFolder();
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "data_dir_view") return VIEW;
      if (cmd === "data_dir_precheck") throw "boom";
      return null;
    });

    await clickMigrate(wrapper);

    expect(wrapper.find(".confirm-modal").exists()).toBe(false);
    expect(wrapper.text()).toContain("settings.dataDirFailed");

    wrapper.unmount();
  });

  it("用户取消选择目录时不预检也不弹窗", async () => {
    const wrapper = mountTab();
    await flushPromises();
    openMock.mockResolvedValueOnce(null);

    await clickMigrate(wrapper);

    expect(invokeMock).not.toHaveBeenCalledWith("data_dir_precheck", expect.anything());
    expect(wrapper.find(".confirm-modal").exists()).toBe(false);

    wrapper.unmount();
  });
});
