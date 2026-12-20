# v0.6.8 — 2026-12-20

## v0.6.8 - What's New

- **🎮 Downloads Work While the Game Is Running:** Downloading a mod while Age of Empires II is open no longer ends in an error. The download and extraction still finish, and the mod waits as a pending task until you close the game.
- **📋 Pending Tasks in One Compact List:** Pending mods now appear as a short list at the top of the Local Mods page — a small cover, the mod name, a status badge, one line of explanation and an action button on the right. The Local Mods page, the favourites page, the mod detail panel and the download manager share the same state, and pending mods never mix into the normal mod list.
- **⏳ Two Clear Pending States:** *Waiting to install* means the download is finished and the files are staged — close the game and press Install. *Registration pending* means the files are already in place — press Complete registration. Neither asks you to download the mod again.
- **💬 Quieter Messages:** A failed action is reported only under the affected row, the game-running notice is plain text without empty brackets, and technical file names stay out of everyday hints.
- **🖼️ Image Preview Close Button:** In the gallery preview, the close button no longer sits underneath the next-page area, so it stays clickable at any window size.

## v0.6.8 - 更新内容

- **🎮 游戏运行期间也能正常下载：** 游戏开着的时候下载 Mod 不再中途报错。下载与解压会照常完成，任务先转为待处理任务，等游戏关闭后再继续。
- **📋 待处理任务集中成一条紧凑列表：** 待处理的 Mod 现在显示在本地模组页顶部，每行只有小封面、名称、状态徽标、一句说明和右侧按钮。本地页、收藏页、详情面板与下载管理器共用同一份状态，待处理任务不会混进正式 Mod 列表。
- **⏳ 两种待处理状态更好区分：** 「待安装」表示下载已完成、文件还在暂存位置，关掉游戏后点「安装」即可；「待完成登记」表示文件已经就位，点「完成登记」补齐状态。两种情况都不需要重新下载。
- **💬 提示更克制：** 操作失败只在对应那一行下方提示；游戏运行提示改为普通说明文字，不再出现空括号；技术性文件名不再出现在日常提示里。
- **🖼️ 图片预览的关闭按钮：** 多图预览时，关闭按钮不再被右侧的翻页区域遮住，各种窗口尺寸下都能正常点击。

---

# v0.6.7 — 2026-12-14

## v0.6.7 - What's New

- **📋 Copy for Selected Text:** Right-clicking selected plain text in a normal area now shows a native Copy command. Other browser items (refresh, save page, print, inspect, and so on) are still stripped by the WebView2 menu filter; empty or whitespace-only selections keep the previous blocked behavior.
- **Menu Boundaries Unchanged:** Editable fields still keep Cut, Copy, Paste and Select All; password fields keep their built-in copy restrictions; mod cards keep their custom context menu.

## v0.6.7 - 更新内容

- **📋 选中文本可复制：** 在普通区域选中文字后，右键现在会出现原生“复制”命令；刷新、另存为、打印、检查等浏览器菜单项仍被移除；空白或仅含空格的选区保持原有屏蔽行为。
- **菜单边界不变：** 输入框等可编辑区域仍保留剪切、复制、粘贴、全选；密码框保持原有复制限制；模组卡片仍使用自定义右键菜单。

---

# v0.6.6 — 2026-12-14

## v0.6.6 - What's New

- **🖱️ Clean Edit Menus:** Right-clicking an input, text field or editable area now shows only the native Cut, Copy, Paste and Select All commands. The other built-in items and extra separators are removed; each item keeps its original enabled state, and password fields keep their built-in copy restrictions.
- **🗂️ Context Menu Boundaries Kept:** Custom menus on mod cards still work as before, and plain areas still suppress the browser default menu. Only editable targets are filtered.
- **↔️ Resizable Panels:** The mod detail panel and the filter sidebar can now be resized by dragging their edge or with arrow keys. Widths are clamped and remembered between sessions.
- **🎛️ Compact Top Bar:** A new appearance option hides the text of the Start Game and Favorites top-bar buttons, keeping the icons, tooltips and accessible labels.
- **🖼️ Stable Gallery Images:** Browsing an online mod's screenshots no longer swaps in another mod's cover. The preview follows the selected picture by identity, and stale delayed responses can no longer overwrite the current mod's images.
- **🔒 Safer Diagnostic Export:** Diagnostic logs and exported copies now redact URLs, credentials and other sensitive fields. The clipboard only receives sanitized text, and exports are classified as safe, warning or blocked.

## v0.6.6 - 更新内容

- **🖱️ 精简编辑菜单：** 在输入框、文本域或可编辑区域右键时，只显示原生的剪切、复制、粘贴、全选命令；其余内置菜单项和多余分隔线已移除。菜单项保持原有可用状态，密码框仍遵循系统自带的复制限制。
- **🗂️ 菜单边界保持不变：** 卡片上的自定义右键菜单照常工作；普通区域仍屏蔽浏览器默认菜单，仅对可编辑目标进行过滤。
- **↔️ 面板可拖拽调整：** Mod 详情面板和筛选侧栏现在可以拖拽边缘或用方向键调整宽度，宽度有上下限，并在重启后保持记忆。
- **🎛️ 紧凑顶栏：** 新增外观选项，可隐藏「开始游戏」和「收藏」顶栏按钮的文字，保留图标、提示与无障碍标签。
- **🖼️ 图集图片更稳定：** 浏览在线 Mod 截图时不会再串成其他 Mod 的封面；预览按图片身份跟随定位，迟到的旧响应不会再覆盖当前 Mod 的图片。
- **🔒 诊断导出更安全：** 诊断日志与导出副本会脱敏 URL、凭据等敏感字段；剪贴板只接收脱敏后的文本，导出内容按安全、警告、阻断分级。

---

# v0.6.5 — 2026-12-12

## v0.6.5 - What's New

- **⬇️ Download, Verify, Then Install:** In-app update now downloads the update, verifies its signature, and shows the version, file name and real save location before anything is installed. Nothing runs silently.
- **📌 Downloaded Update Stays Available:** A downloaded, signature-verified installer is no longer discarded by a later update check — even when that check reports "up to date" or fails because the update list cannot be reached. The install button stays where it was.
- **🔌 Install Without the Update Server:** Installing a downloaded update no longer requires the online update list. The package is read from disk and its signature re-verified right before the installer starts, so an update you already downloaded still installs when GitHub is unreachable.
- **🧾 Clearer Errors:** If the local record of a downloaded package is damaged or outdated, the manager now says the package record is unusable and asks you to download again, instead of blaming the update list.
- **📂 Open the Installer Location:** A new button opens the folder that contains the downloaded installer, so you can start it manually if you prefer.
- **🎛️ One State Across the App:** The settings page and the update notice panel now show the same status, the same install button and the same download progress, and the install entry no longer disappears while an update check is running.

## v0.6.5 - 更新内容

- **⬇️ 下载、验签、再安装：** 应用内更新会先下载并验证签名，然后显示版本、文件名和真实保存位置，确认之后才会安装，不会静默执行。
- **📌 已下载的更新包会保留：** 下载并签名验证通过的安装包不会再被后续的更新检查清掉——即使那次检查得到「已是最新」或因为取不到更新清单而失败，安装入口都会留在原处。
- **🔌 没有更新服务器也能安装：** 安装已下载的更新不再依赖在线清单。启动安装程序前会从磁盘读取安装包并重新校验签名，因此已经下载好的更新在 GitHub 无法访问时仍然可以安装。
- **🧾 更准确的报错：** 如果本地下载记录损坏或已过期，管理器会明确提示「安装包记录不可用，请重新下载」，而不是把问题说成「更新清单暂时不可用」。
- **📂 打开安装包所在目录：** 新增按钮可直接打开安装包所在的文件夹，需要时可以手动运行安装程序。
- **🎛️ 全应用统一状态：** 设置页与右下角更新提示面板现在显示同一份状态、同一个安装按钮和同一份下载进度；检查更新进行中，安装入口也不会消失。

---

# v0.6.4 — 2026-12-11

## v0.6.4 - What's New

- **✨ Release History Window:** The release history window now appears automatically after installing and restarting a new version.
- **📚 Full Release History:** Browse the complete release history of every version and switch between Simplified Chinese and English.
- **🎯 Auto Focus & Language Memory:** Automatically highlights the newly installed version and remembers your language preference.
- **📌 About In-App Updates:** In-app updates are supported only by the Windows installer (NSIS) version. Users of the Portable ZIP version need to download new versions manually.
- **📌 Update Source:** In-app updates use GitHub as the update source. If GitHub is inaccessible, the download fails, or other network problems occur, please download the latest version manually from GitHub Releases or Lanzou Cloud.

## v0.6.4 - 更新内容

- **✨ 更新日志窗口：** 安装新版本并重新启动后，自动显示更新日志。
- **📚 完整历史：** 可以浏览所有历史版本的更新内容，并在简体中文和 English 之间切换。
- **🎯 自动定位与语言记忆：** 自动定位到刚刚安装的版本，并记住上次选择的日志语言。
- **📌 关于应用内更新：** 仅 Windows 安装包（NSIS）版本支持应用内更新。使用 Portable 压缩包版本的用户需要手动下载新版本。
- **📌 更新源说明：** 应用内更新使用 GitHub 作为更新源。如果遇到 GitHub 无法访问、下载失败或其他网络问题，请前往 GitHub Releases 或蓝奏云手动下载最新版本。

---
# v0.6.3 — 2026-12-11

## v0.6.3 - What's New

- **🖼️ Mod Image Galleries:** Browse all official screenshots directly from a mod's detail page, with easy previous / next navigation. Cover images are now shared across online, local and favorite mods, reducing unnecessary downloads.
- **🌐 Built-In Site Viewer:** Open official mod pages in a separate window within the manager, or choose to use your system browser instead.
- **🗂️ Better Mod Details:** Mod details load more intelligently, making better use of available cached information. A new Problem Mods list shows which mods failed to load and lets you retry them.
- **📊 Indexing Progress:** Track detail updates directly from the status bar, including progress and failures.
- **⬆️ In-App Updates:** NSIS installer users can now download and install updates directly in the manager, without manually downloading and running an installer. Portable users can continue updating manually.
- **🌍 Five Languages:** Improved translations across the index dashboard, status bar and update panel in Simplified Chinese, English, Spanish, German and Russian.
- **🔁 More Reliable Translations:** Improved translation service fallback, helping translations recover from temporary network problems and service rate limits.
- **🐛 Bug Fixes:** Fixed an issue where quickly changing sort order or loading more mods could display outdated results. Improved login-state detection to reduce incorrect login status after network changes.

## v0.6.3 - 更新内容

- **🖼️ Mod 图片图集：** 现在可以直接在 Mod 详情页浏览官网发布的全部截图，并通过上一张 / 下一张轻松切换。在线、本地和收藏 Mod 共享封面缓存，减少重复下载。
- **🌐 内置网页查看器：** 无需离开管理器即可在独立窗口中浏览 Mod 官网，也可以选择使用系统浏览器打开。
- **🗂️ 更完善的 Mod 详情：** 优化详情加载方式，更合理地利用已有缓存。新增「问题 Mod」清单，显示加载失败的 Mod 及其原因，并支持重新尝试。
- **📊 索引进度显示：** 可以直接在底栏查看 Mod 详情补齐进度和失败状态。
- **⬆️ 应用内更新：** NSIS 安装版现在可以直接在管理器内下载并安装更新，无需手动下载和运行安装程序。Portable 版仍然支持手动更新。
- **🌍 支持五种语言：** 完善索引面板、底栏状态和更新面板的简体中文、英语、西班牙语、德语及俄语翻译。
- **🔁 翻译更加可靠：** 优化翻译服务的自动切换机制，遇到网络问题或服务限流时，更容易恢复翻译。
- **🐛 问题修复：** 修复快速切换排序或加载更多 Mod 时，列表可能显示旧结果的问题；改进登录状态判断，减少网络切换后出现错误登录状态的情况。

---
# v0.6.2 — 2026-11-30

## v0.6.2 - What's New

- **🚀 Background Data Sync:** The index sync task now runs in a continuous loop until all details are cached, no longer requiring manual restarts every 120 items.
- **🛡️ UI Status Fix:** Resolved the issue where the progress panel falsely displayed "Idle" after a batch finished. Added an "All done" status when the queue is completely empty.
- **⚡ Performance:** Optimized disk writing strategy to reduce UI stuttering during large background syncs.

## v0.6.2 - 更新内容

- **🚀 后台数据同步：** 索引同步任务现在会自动连续运行直到全量完成，不再需要每次手动重新点击。
- **🛡️ 状态显示修复：** 修复了批次抓取结束后进度面板误显示“空闲”的问题，并新增“已全部完成”状态。
- **⚡ 性能优化：** 优化了磁盘写入策略，降低了海量数据同步时的界面卡顿感。

---

# v0.6.1 — 2026-11-29

## v0.6.1 - What's New

- **⚡ Index Fully Local:** Release-date ascending / descending sorting now runs entirely on the local index, so the list orders instantly even when offline.
- **📊 New Index Dashboard:** A dedicated index page lives in Settings, reachable in one click from the status bar popup. It shows live progress, filters out delisted mods, and reports how many mods were newly added.
- **🚀 Instant Details & Background Cache:** While browsing the list, mod details and publish dates are cached in the background; opening a mod's information has zero delay.
- **🛡️ Stability Fixes:** Resolved the underlying lock issue that could freeze the UI when clicking pause / resume during a long background sync or after a network switch.

## v0.6.1 - 更新内容

- **⚡ 索引彻底本地化：** 按发布时间正序 / 倒序完全依赖本地索引，断网也能极速排序。
- **📊 全新索引仪表盘：** 设置里新增独立索引页，底栏弹窗一键直达，实时展示进度、自动过滤下架 Mod、提示新增 Mod 数量。
- **🚀 详情秒开与后台缓存：** 浏览列表时自动在后台缓存详情与发布时间，点开 Mod 信息零延迟。
- **🛡️ 稳定性修复：** 解决长时间后台同步或网络切换时，点击暂停 / 继续导致界面卡死的底层死锁问题。

---

# v0.6.0 — 2026-11-25

## v0.6.0 - What's New

- **🔐 Login & Logout:** The login, logout, and silent re-authentication flows are now unified. Stale callbacks from a cancelled or replaced sign-in are discarded, a temporarily unreachable network no longer reads as a logged-out session, and you can sign in again immediately after signing out.
- **🌐 Proxy & Connection Detection:** The account and proxy status checks have been reworked. The proxy indicator reads its source independently instead of waiting for a full network diagnosis, so a slow first probe or a failed diagnosis no longer hides the known proxy state; expired or failed sessions are classified and handled consistently.
- **🐞 Hidden Mod Details:** The details panel no longer keeps showing a hidden local mod. A hidden, removed, or no-longer-valid selection falls back to the empty state; after a rescan the first visible mod is selected instead of a hidden one, and switching pages or restarting the app cannot bring a hidden mod back into the details panel.

## v0.6.0 - 更新内容

- **🔐 登录与退出：** 登录、退出和静默重登流程已统一。被取消或被替代的旧登录回调会被丢弃；临时断网不再被误判为已退出；退出后可以立即重新登录。
- **🌐 代理与连接检测：** 账号与代理状态检测经过重做。代理标识独立读取来源，不再等待完整网络诊断，首轮探针较慢或诊断失败时已知的代理状态不会消失；失效或失败的会话统一分类处理。
- **🐞 隐藏模组详情：** 详情面板不再残留已隐藏本地模组的信息。选中项被隐藏、移除或失效后进入空态；重扫后默认选中第一条可见模组而非隐藏项；切换页面或重启程序都不会把隐藏模组带回详情面板。

---

# v0.5.9 — 2026-11-23

## v0.5.9 - What's New

- **⬆️ Back to Top:** When you scroll a long mod list, a small semi-transparent arrow appears at the bottom center of the list. Click it to glide smoothly back to the top; it hides itself once you are there. On by default, and can be switched off in Settings → Appearance.
- **🃏 Tidy Cards:** Titles now take a fixed two lines and the action row keeps a fixed height, so cards line up cleanly. A saved custom name replaces the original title on the card, and the real name stays in the tooltip.
- **➖ Card Divider:** A faint dashed line separates the title from the info rows, so taller cards no longer look half-empty. Decorative only, it never changes card height; on by default and switchable in Settings → Appearance.
- **🐞 List View Fix:** In list view, the enable / disable controls, the data-mod mark and status badges are no longer hidden by mistake.
- **🌗 Brighter Install Date:** The "installed on" line is easier to read, especially in the dark theme.

## v0.5.9 - 更新内容

- **⬆️ 回到列表顶部：** 长列表向下滚动后，列表底部中央会出现一个半透明的小箭头；点击平滑回到顶部，到顶后自动隐藏。默认开启，可在「设置 → 外观」里关掉。
- **🃏 卡片排布更整齐：** 标题固定占两行、底部操作行固定高度，卡片对得齐；有备注名时卡片只显示备注名，原名称保留在悬停提示里。
- **➖ 卡片分隔线：** 标题与信息行之间加了一条很淡的虚线，被拉高的卡片不再显得空；纯装饰、不改变卡片高度，默认开启，可在「设置 → 外观」里关掉。
- **🐞 列表视图修复：** 列表模式下不再误隐藏启用 / 禁用控件、数据模组标记和状态徽章。
- **🌗 安装时间更清楚：** 「安装于」这一行提亮，暗色主题下更容易看清。

---

# v0.5.8 — 2026-11-21

## v0.5.8 - What's New

- **🖼 Cover Preview:** Click a cover in the mod details panel to view it full screen. Zoom with the mouse wheel, drag to move around, and press Esc or click outside the image to close.
- **🔎 Grid / List Switch:** On narrow windows the grid / list switch now shows only its two icons, so the labels are no longer cut off. They come back as soon as there is room again.

## v0.5.8 - 更新内容

- **🖼 封面大图预览：** 在模组详情里点击封面即可全屏查看，滚轮缩放、拖动查看，按 Esc 或点击图片以外区域关闭。
- **🔎 网格 / 列表切换：** 窗口变窄时，网格 / 列表切换只显示图标，标签不再被截断；窗口放大后文字自动回来。

---

# v0.5.7 — 2026-11-20

## v0.5.7 - What's New

- **🗂 Hidden Local Mods:** Right-click a local mod to hide it from the default list. Hidden mods remain available in a dedicated "Hidden" sidebar category and can be restored at any time. The preference is stored locally only; it does not change the mod's enabled state, favorites, files, or game loading order.
- **⭐ Favorites Workspace:** The Favorites sidebar now filters only **Installed** and **Not installed**. Local source, status, and tag filters no longer appear in the Favorites page. Installed favorite cards reuse the local context-menu actions, while uninstalled favorites keep the online install actions.
- **⏸ Download Pause & Resume:** Active ZIP downloads can be paused. The retained temporary file can be resumed from the download queue within the same app session. If the server does not return a resumable segment, or the retained file does not match, the queue reports the reason and cleans up before retrying. Restarting the app does not restore an in-progress resume context; old interrupted tasks fall back to failure and must be downloaded again.
- **🌐 Translation Fix:** Title translation is no longer blocked when the description is too short or missing. Short or empty descriptions are handled separately from content that has not finished loading.
- **🎨 Topbar & Sidebar:** The Favorites entry and grid/list switch keep a consistent order across Local, Online, and Favorites. On narrow windows, the Favorites button collapses to a star icon.

## v0.5.7 - 更新内容

- **🗂 本地模组隐藏：** 右键本地模组即可从默认列表隐藏；隐藏条目会保留在左侧「隐藏」分类中，可随时取消隐藏。该偏好只保存在本机，不改变模组的启用状态、收藏、文件或游戏加载顺序。
- **⭐ 收藏工作区：** 收藏页左侧现在只保留「已安装」和「未安装」两个筛选，不再混入本地页的来源、启用状态和标签分类。已安装的收藏卡片复用本地卡片右键操作；未安装的收藏保留在线安装操作。
- **⏸ 下载暂停与继续：** ZIP 下载过程中可以暂停；在同一应用会话内，可基于保留的临时文件从下载队列继续下载。如果服务器不返回可续传片段，或临时文件与下载记录不匹配，队列会说明原因并清理后再重试。重启应用不会恢复进行中的续传上下文，旧的中断任务按失败处理，需要重新下载。
- **🌐 翻译修复：** 描述过短或为空时，不再连带阻止标题翻译；短内容、空内容与「描述尚未加载」现在分开判断。
- **🎨 顶栏与侧栏：** 本地、在线、收藏三个页面的收藏入口与网格 / 列表切换顺序保持一致；窄窗口下收藏按钮折叠为星星图标。

---

# v0.5.6 — 2026-11-16

## v0.5.6 - What's New

- **⭐Favorites:** Improved the favorites data source and interaction behavior. Installed favorites keep using cached official metadata instead of switching to local `info.json`, and installing or uninstalling no longer swaps the displayed information.
- **🗂Index Cache:** Improved the official online mod index cache sync and status display. The settings page now offers a manual "Update Index" action, and the status bar can show longer localized index text without exposing local file paths.

## v0.5.6 - 更新内容

- **⭐收藏功能：** 优化收藏页的数据来源与操作表现。已安装的收藏继续使用缓存的官方元数据，安装或卸载不会切成 `info.json` 的本地信息。
- **🗂索引缓存：** 优化官方在线模组索引的缓存同步与状态展示。设置页新增“立即更新索引”入口，底栏索引状态可完整显示更长的本地化文本，且悬停不再显示本地文件路径。

---

# v0.5.5 — 2026-11-16

## v0.5.5 - What's New

- **⚡Caching & Indexing:** Favorites now build their own data source on top of the existing online list cache, official detail cache and offline metadata snapshot instead of patching two page-level filters. An installed favorite keeps reading the cached official entry, and the offline snapshot carries the official fields so a mod still shows the same info after a restart or without network.
- **🎨Lists & Interface:** Favorites is now a standalone third workspace next to Local and Online. Its info area (title / author / description / published / last updated / version / subscriptions / official cover) always comes from the official online entry, while the local install state only decides the action area: `[Download & install]` when not installed, the local enable/disable and uninstall controls when installed. Installing or uninstalling never swaps the metadata for the local `info.json`.
- **🐞Context Menu:** Fixed the "Translate" item being greyed out in the card context menu while the detail panel could translate the same mod, and fixed favorites items being handled as plain online mods (wrong cover source and wrong refresh path).
- **⭐Favorites Navigation:** The 「My favorites」 entry in both sidebars now navigates to the Favorites workspace instead of toggling a filter inside the current page, so the page you happen to be on can no longer change how favorites are displayed.

## v0.5.5 - 更新内容

- **⚡缓存与索引：** 收藏改为在既有在线列表缓存、官方详情缓存与离线元数据快照之上建立自己的数据源，不再给两个页面级筛选互相打补丁。已安装的收藏仍读取缓存的官方条目；离线快照会带上官方字段，重启或断网后同一个模组仍显示同一份信息。
- **🎨列表与界面：** 收藏升级为与「本地」「在线」并列的第三个独立工作区。信息区（标题 / 作者 / 描述 / 发布时间 / 最后更新 / 版本 / 订阅数 / 官方封面）始终来自官方在线条目，本机安装状态只决定操作区：未安装显示 `[下载安装]`，已安装显示本地启停与卸载等操作。安装或卸载都不会把元数据换成本地 `info.json` 的内容。
- **🐞右键菜单：** 修复卡片右键菜单里的「翻译」始终置灰、而详情面板同一模组可翻译的不一致，修复收藏条目被当成普通在线模组处理（封面来源与刷新链路错误）。
- **⭐收藏入口：** 两个侧栏的「我的收藏」改为跳转到收藏工作区，不再切换当前页面的筛选状态，当前停留在本地页还是在线页都不再影响收藏的展示逻辑。

---

# v0.5.4 — 2026-11-15

## v0.5.4 - What's New

- **⚡Caching & Indexing:** The official mod index status (automatic progress and failure retry) now lives in the bottom status bar, with a single manual retry entry and a single-flight sync so repeated triggers cannot overlap. Favorites whose mods are already installed on disk now read their cover from the local mod folder instead of asking the server, fixing the "no cover / no thumbnail provided by the server / failed to fetch cover" loop.
- **🎨Lists & Interface:** The status bar keeps only the scan warning, with the index block pinned before the proxy pill so the right-hand group stays aligned at any width; local and online favorites now split cover, cover refresh and detail wording by each item's real source instead of the page it is shown on.
- **🐞Context Menu:** Fixed the "Translate" item being greyed out in the card context menu while the detail panel could translate the same mod, and fixed items in the favorites view being treated as online mods (wrong cover source and wrong refresh path).

## v0.5.4 - 更新内容

- **⚡缓存与索引：** 官方模组索引状态（自动进度与失败重试）整合进底部状态栏，只保留一个手动重试入口，同步任务单飞避免重复触发互相干扰；收藏中已安装在磁盘上的模组改为读取本机模组文件夹的封面，不再向服务器请求，修复「无封面 / 服务端未提供缩略图 / 获取封面失败」的循环。
- **🎨列表与界面：** 底栏只保留扫描警告，索引信息固定在代理胶囊之前，右侧分组在任意宽度下保持对齐；本地与在线两侧的收藏按每条项目的真实来源分流封面、封面刷新与详情文案，不再按当前所在页面判断来源。
- **🐞右键菜单：** 修复卡片右键菜单里的「翻译」始终置灰、而详情面板同一模组可翻译的不一致，修复收藏视图中项目被当成在线模组处理（封面来源与刷新链路错误）。

---

# v0.5.3 — 2026-11-14

## v0.5.3 - What's New

- **📜Release History Built In:** Settings → About → *Release history* is now shipped inside the app instead of being fetched from GitHub. The full history back to v0.1.0 appears the moment you expand it, works offline, and no longer disappears when GitHub is unreachable or the anonymous API hits its rate limit. The separate *Check for updates* feature still uses the network exactly as before.

## v0.5.3 - 更新内容

- **📜更新历史内置：** 设置 → 关于的「更新历史」改为随软件构建、安装的内置记录，不再实时请求 GitHub。展开即可看到从 v0.1.0 起的全部版本，断网、GitHub 不可达或接口限流都不会再让历史空掉或加载失败；独立的「检查更新」仍照原样联网工作，两条路径互不影响。

---

# v0.5.2 — 2026-11-14

## v0.5.2 - What's New

- **🌍Languages:** Added German (Deutsch) and Russian (Русский) — the UI now ships in five languages.
- **📏Online Size Sorting:** Online mods can be sorted by file size. Sizes come from cached mod info, so a mod shows no size until its info has been cached. The feature is off by default — enable it in *Settings → General*.
- **🎨Interface:** Detail-panel layout, settings interactions and status-bar colors polished; the load priority is shown in the mod detail again.

## v0.5.2 - 更新内容

- **🌍多语言：** 新增德语（Deutsch）与俄语（Русский），界面共支持五种语言。
- **📏在线按大小排序：** 在线模组可按文件大小排序。体积取自已缓存的模组信息，未缓存的模组在该信息缓存前没有体积、暂不参与排序。功能默认关闭，需在「设置 → 通用」中手动开启。
- **🎨界面优化：** 优化详情面板布局、设置页交互与状态栏配色，模组详情恢复显示「加载优先级」。

---

# v0.5.1 — 2026-11-12

## v0.5.1 - What's New

- **✨Mod Details:** Improved the Mod detail page with clearer information and more convenient actions. Users can switch between icon and text button styles. Right-clicking the card allows for convenient module management.
- **🎨Appearance:** Added 8 accent colors with light and dark themes. Improved color selection and added customizable card decorations, including installed-Mod background colors, accent borders, and corner stripes.
- **🖼️Cover Images:** Improved cover image detection and fallback handling. Added a button to retry retrieving Mod covers.
- **📦External Mods (Experimental):** External Mod importing and management with limited ZIP support. This feature is experimental; RAR, 7z, folders, and batch importing are not supported.
- **🌐Browsing Experience:** Improved Mod card presentation, search, offline information access, and multilingual support.

## v0.5.1 - 更新内容

- **✨模组详情：** 优化详情页信息布局与操作体验，支持切换图标或文字按钮样式，右键卡片可以便捷地进行模组管理。
- **🎨外观设置：** 新增 8 种强调色及浅色/深色主题；优化颜色选择，并支持自定义卡片装饰，包括已安装 Mod 的背景色、主题色边框和右下角斜线。
- **🖼️封面图片：** 改进封面识别与加载失败回退机制，新增封面重新获取功能。
- **📦外部 Mod（实验性）：** 外部 Mod 导入与管理，现阶段仅有限支持 ZIP 文件。该功能仍处于实验阶段，不支持 RAR、7z、文件夹及批量导入。
- **🌐浏览体验：** 优化 Mod 卡片展示、搜索、离线信息查看及多语言支持。

---

# v0.5.0 — 2026-11-10

## v0.5.0 - Update Notes
### ✨ New Features
- Automatically remembers the last position, size, and maximized state of the main window when closed, and restores it on the next launch, eliminating the need to manually adjust every time.
- The sidebar categories for local and online mods now support independent collapse and expand, with group states persisted locally to reduce information density pressure in long lists.
- Mod update detection optimization: up to 5 concurrent requests to reduce waiting time for individual checks; added detection result caching to reduce duplicate requests; the left list dynamically displays the "Updates Pending" count and entry, and automatically hides when there are no mods to update.
- Optimized the UI performance when the window is resized, now the buttons are no longer squeezed.
- 
### 🧪 Experimental
- Third-party ZIP mod import: added an experimental import entry, for verification only, not recommended for use as a formal feature yet.
- 
## v0.5.0 - 更新内容

### ✨ 新增
- 自动记忆主窗口上次关闭时的位置、尺寸和最大化状态，下次启动直接恢复，不再每次手动调整。
- 本地模组和在线模组侧边栏的分类分组支持独立折叠与展开，分组状态本地持久化，减少长列表的信息密度压力。
- 模组更新检测优化：最多 5 路并发请求，减少逐个检测等待时间；增加检测结果缓存，减少重复请求；左侧列表动态显示「待更新」数量及入口，没有待更新模组时自动隐藏。
- 优化了ui在窗口缩放时的表现，现在按钮不会被挤压了

### 🧪 实验性
- 第三方 ZIP 模组导入：新增实验性导入入口，仅供验证，暂不建议作为正式功能使用。

---

# v0.4.9 — 2026-11-09

## v0.4.9 - Under the hood

### 🛠 Fixes
- **Backend error protocol**: hundreds of hardcoded Rust messages are now wrapped in a standard `aoe2mm:err:<code>` envelope. The UI resolves every error through a single translation path, laying the groundwork for more languages down the road.
- **"Fake login" fixed**: the account session probe is rebuilt so a network hiccup no longer shows "logged in" while downloads actually fail. The bottom-left status now reflects reality.
- **Dead-link hint**: when the official API returns an invalid download URL, the detail panel now shows a clear *"this mod's download link has expired — the author may have removed it"* instead of a raw English parser string like `relative URL without a base`.
- **Sidebar tag leak**: scan-time error codes (e.g. `aoe2mm:err:scan.tagOther`) no longer leak into the left sidebar; they are resolved through the same translation pipeline as every other error.

---

## v0.4.9 - 底层升级

### 🛠 修复
- **底层错误码全面升级**：数百处硬编码的 Rust 文本统一替换为 `aoe2mm:err:<code>` 错误码协议，前端经单一翻译出口解析，为未来支持更多语言打下基础。
- **修复「假登录」问题**：重构账号会话探测逻辑，网络波动时不再误报「已登录、实则无法下载」；左下角状态与真实可用性一致。
- **修复死链提示**：官方 API 返回无效下载链接时，详情面板现在明确提示「该模组的下载链接已失效，可能是作者已将其删除」，不再直接抛出 `relative URL without a base` 这类底层英文串。
- **修复侧栏分类协议串泄露**：扫描阶段的错误码（如 `aoe2mm:err:scan.tagOther`）不再原样显示在左侧侧边栏，统一走翻译管道。

---

# v0.4.8 — 2026-11-07

## v0.4.8 - Fixes & Improvements

### ✨ New
- Full Spanish (Español) UI: every screen, dialog and toast is translated. The language picker now offers English / Español / 中文 and the choice is remembered in `settings.json`.
- Backend error messages are translated: raw Rust errors are matched as whole sentences and rendered in the current UI language, with the original path / cause kept in place. Non-Chinese UIs no longer show mixed Chinese-English text.
- Settings - Appearance: weight and line spacing moved from dropdowns to left/right toggle buttons; new card weight and a serif / sans-serif font switch. English UI gets its own font stack and slightly tighter tracking.
- Settings window is now a floating, draggable panel: move it aside and keep working in the main window.
- The bottom-left "Account & network" area is rebuilt into a single entry point: a fixed label with the live status shown beside it, plus a popup menu holding the account line (cookie source and count), "Check connection" (login state and a real request in one go) and "Sign out / clear cache". The duplicate account block in the online sidebar is gone.

### 🛠 Fixes
- Settings - General & Storage: folder paths and buttons no longer squeeze each other; action buttons moved to the left and wrap when space is tight.
- Settings - Mod translation: the online data cache figure is hidden and the "clear translation cache" button is removed; the explanation now sits under the batch translation section.
- Errors raised on the online mod browser now go through the same translation path as the rest of the app.
- Signing out reports the real reason when it fails (for example a file still in use) instead of claiming success. "Check connection" now always answers, in all four login/network combinations.

---

## v0.4.8 - 修复与优化

### ✨ 新增
- 完整西班牙语界面：所有页面、对话框与提示均已翻译；语言下拉现有 English / Español / 中文，选择记在 `settings.json`。
- 后端错误消息翻译：Rust 原文按整句匹配后转成当前界面语言，并保留原始路径 / 原因；非中文界面不再出现中外混排。
- 设置 - 外观：字重与行距由下拉改为左右切换按钮，新增卡片字重、衬线 / 非衬线字体切换；英文界面使用专用字体栈并略微收紧字距。
- 设置窗口改为可拖动的浮动面板，可挪到一边继续操作主界面。
- 左下角「账号与网络」重做为一处入口：按钮文案固定、状态文字显示在右侧，弹出菜单内含账号信息（凭据来源与数量）、「校验连接」（登录状态与真实请求一次完成）与「退出登录 / 清缓存」；在线页侧栏重复的账号块已移除。

### 🛠 修复
- 设置 - 通用 / 存储：路径与按钮不再互相挤压，操作按钮统一左移、空间不足时换行排列。
- 设置 - 模组翻译：隐藏在线数据缓存统计、「清理翻译缓存」按钮已移除，说明文本移到「批量翻译」下方。
- 在线模组页的报错统一走翻译出口。
- 退出登录失败时如实提示原因（如文件仍被占用），不再假报成功；「校验连接」在登录与网络的四种组合下都会给出结果。

---

# v0.4.7 — 2026-11-07

## v0.4.7 - Fixes & Improvements

### 🛠 Fixes
- Downloads no longer hang after a connection drop: 60s socket idle timeout and 900s overall timeout on the Rust side, plus a 20-minute watchdog in the UI. One stuck task can no longer block the whole queue.
- "Download not responding" now appears after 5 seconds without progress, and cancelling at that point releases the queue immediately.
- Failed downloads can be retried directly from the download panel.
- Network errors are shown in plain language; raw TLS / OS error strings are no longer exposed.
- The install report (final path, backup info) is no longer shown after a successful install.

### ✨ New
- Local mods: new "Download order" sort option - newest downloaded or reinstalled first, mods without install records last.
- Settings - About: the author profile link is replaced by a "Feedback & suggestions" row with a GitHub Issue button that opens the issue tracker.

---

## v0.4.7 - 修复与优化

### 🛠 修复
- 断网后下载不再卡死：Rust 侧增加 60 秒 socket 空闲超时与 900 秒整体超时，界面侧增加 20 分钟看门狗；单个任务挂起不会再堵死整个队列。
- 无进度 5 秒即提示「下载无响应」，此时点取消可立即释放队列。
- 下载失败的任务可直接在下载面板重试，无需先移除再重新添加。
- 网络错误改为通俗文案，不再向用户暴露 TLS / 系统错误原文。
- 安装成功后不再显示路径与备份报告。

### ✨ 新增
- 本地模组页新增「按下载顺序」排序：最近下载或重装排最前，无安装记录的排最后。
- 设置 - 关于：「作者主页」改为「反馈或建议」，并提供打开 GitHub Issue 的按钮。

---

# v0.4.6 — 2026-11-06

## v0.4.6 - Fixes & Improvements

### 🔧 Changes
- Subscription conflict notice reworked: the popup that appeared after a mod was localized is gone. Instead, the local list header now always shows a one-line note reminding you that mods living in the `local` folder can be downloaded a second time by the game while the account is still subscribed - check the "Unsubscribed?" badge on the card, then unsubscribe in game or on the website if you see duplicates. Nothing is blocked, nothing pops up.
- The reminder is a single line of muted text in the list header: it never covers the list, never steals focus, and collapses to an ellipsis on narrow windows.
- Translation request pacing lowered from 250 ms to 800 ms per outgoing HTTP request, to reduce HTTP 429 rate limiting from the free endpoints. The pace still widens automatically when throttled and narrows again after a run of successes.

### 🛠 Fixes
- English UI no longer shows hard-coded Chinese: the view switcher (grid / list), the mod detail panel section titles and the Settings - Appearance / Typography section are now fully localized.
- The status bar now always speaks the language you selected, including messages that were raised before the language switch took effect.

### ✨ New
- Settings - Translation: the unfinished "Custom endpoint (in development)" option is removed. Only Auto / Google / MyMemory remain; an old config that still points at the custom endpoint falls back to Auto automatically.

---

## v0.4.6 - 修复与优化

### 🔧 调整
- 订阅冲突提示改版：本地化完成后弹出的提示框已移除。改为在本地列表抬头常驻一行说明——`local` 目录里的模组，在账号仍处于订阅状态时游戏会再下载一份；如果游戏内出现两个相同的模组，卡片上的「建议退订」标记仍在，请到游戏内或官网取消订阅。不弹窗、不阻塞操作。
- 说明只占抬头的一行浅色文字：不遮挡列表、不抢焦点，窗口变窄时自动收成省略号。
- 翻译请求的发送间隔由 250ms 放宽到 800ms，降低免费接口被判定为脚本（HTTP 429）的概率；被限流时仍会自动继续降速，连续成功后逐步恢复。

### 🛠 修复
- 英文界面不再出现硬编码中文：视图切换（网格 / 列表）、模组详情页的分区标题、设置里的「外观 / 排版」整块文案全部改为语言包驱动。
- 底栏状态提示始终使用当前界面语言，包括在语言切换生效之前发出的那几条提示。

### ✨ 新增
- 设置 - 翻译：移除尚未实现的「自定义接口（开发中）」选项，只保留 自动 / Google / MyMemory；历史配置里指向自定义接口的会按「自动」执行，不再报错。

---

# v0.4.5 — 2026-11-06

## v0.4.5 - Fixes & Improvements

### 🛠 Fixes
- Sign-in fixed: the account window is no longer torn down right before opening it (the v0.4.0 regression that made "Sign in" look unresponsive), and the Steam / PlayStation sign-in entries were removed - the app now goes straight to Microsoft / Xbox.
- **Please make sure your Steam account is already linked on the Age of Empires II website** (ageofempires.com) before signing in. An unlinked account can sign in, but the official site will not return your subscribed mods; the sign-in panel now links to the account page and explains this.

### ✨ New
- Settings - About: new "Diagnostics (run log)" section. Describe the problem, then copy a ready-to-paste report (version / OS / problem / last 100 log lines) for AI analysis, or open the log folder in one click. Logs now rotate at 5 MB and keep the latest 5 files, with local time stamps.

### 🔧 Changes
- Settings - Storage: all caches now live in a single "Data & cache folder". A one-click migration moves the old image / mod-info / translation caches safely (copy, verify, atomic rename, delete old; automatic rollback on failure), and settings.json always stays in place as an anchor.

---

## v0.4.5 - 修复与优化

### 🛠 修复
- 登录问题修复：账号窗口不再在打开前被销毁（这是 v0.4.0 之后「点登录没反应」的根因），同时移除了 Steam / PlayStation 登录入口，现在直接使用微软 / Xbox 账号登录。
- **请确保你的 Steam 账号已在帝国时代2官网（ageofempires.com）完成绑定**，否则即使登录成功，官网也不会返回你订阅的模组。登录面板已加入绑定说明与账号中心入口。

### ✨ 新增
- 设置 - 关于：新增「问题诊断（运行日志）」区域。填写问题描述后一键复制完整诊断信息（版本 / 系统 / 问题 / 最近 100 行日志），直接发给 AI 分析；也可一键打开日志所在文件夹。日志按 5MB 滚动，保留最近 5 份，时间戳为本地时间。

### 🔧 调整
- 设置 - 存储：所有缓存合并为单一「数据与缓存总目录」。支持一键安全迁移（复制、校验、原子改名、删除旧目录，失败自动回滚），settings.json 始终留在原处作为定位锚点。

---

# v0.4.4 — 2026-11-06

## v0.4.4 - Improvements

### 🛠 Improvements
- Subscription conflict guard: fixed the case where a localized mod was still force-downloaded by the game. The local list now shows a red "Suggest unsubscribe" badge plus a dedicated dialog that guides you to cancel the subscription on the official website, so the same mod is no longer stored twice.
- Removed the remaining hardcoded Chinese strings from the interface; the English UI is now fully localized.

---

## v0.4.4 - 优化与修复

### 🛠 优化与修复
- 订阅冲突防呆：解决“本地化后游戏依然强制下载”的问题。本地列表新增“建议退订”红标与专属弹窗，引导用户前往官网取消订阅，防止文件重复。
- 清洗了界面残留的硬编码中文，英文界面完美无瑕。

---

# v0.4.3 — 2026-11-05

## v0.4.3 - New Features

### 🚀 New Features
- Added a Launch Game button with automatic game path detection, one-click launch through Steam.
- Improved legacy or non-standard mod structures by auto-filling the missing resources level, removing the in-game mod warning icon.
- The download list now stays docked and always visible.

---

## v0.4.3 - 新增功能

### 🚀 新增功能
- 新增「启动游戏」按钮，自动检测游戏路径，一键唤起 Steam 启动。
- 优化老旧或不规范模组结构，自动补全 resources 层级，告别游戏内模组感叹号。
- 下载列表改为常驻。

---

# v0.4.2 — 2026-11-05

## v0.4.2 - Bug Fixes

### 🐛 Bug Fixes
- Fixed the mod detail page text.

---

## v0.4.2 - 问题修复

### 🐛 问题修复
- 修复详情页文本。

---

# v0.4.1 — 2026-11-04

## v0.4.1 - Download Queue Manager & Bug Fixes

### ✨ New Features
- **Download Queue Manager**: Added a global floating download manager (bottom-right). You can now queue multiple mods; they will download and install sequentially in the background without blocking your browsing.
- **Card Size Settings**: Restored the ability to customize the grid column count (4, 5, or 6 columns) in Settings -> Appearance.

### 🐛 Bug Fixes
- Fixed a critical issue where switching to another mod while downloading would freeze the UI and prevent new downloads.
- Improved download cancellation logic: queued tasks can be removed, and active downloads can be cancelled cleanly.

---

## v0.4.1 - 下载队列管理器与问题修复

### ✨ 新增功能
- **下载队列管理器**：新增右下角全局悬浮下载管理器。支持将多个模组加入队列，后台按顺序串行下载并安装，完全不阻塞你的浏览。
- **卡片列数设置**：在“设置 -> 外观”中恢复了自定义网格列数（4列、5列、6列）的功能。

### 🐛 问题修复
- 修复了下载时切换到其他模组会导致 UI 卡死且无法下载新模组的严重 Bug。
- 优化了下载取消逻辑：排队中的任务可以直接移除，正在下载的任务可以安全中断。

---

# v0.4.0 — 2026-11-01

## v0.4.0 - UI Revolution, Performance & Game Protection

This is a milestone update! We have completely refactored the UI layout to eliminate stuttering, significantly boosted translation speed, added strict protection for Data Mods, and introduced flexible custom cache paths.

### 🛡️ Game Protection
- **Data Mod Exclusion**: Automatically identifies Data Mods (displaying a ⚙️ gear badge). Since the game only allows one Data Mod at a time, the app now strictly intercepts conflicts when enabling multiple Data Mods (via single toggle, batch enable, or presets) to prevent in-game crashes.

### ⚡ Core Performance
- **Translation Boost**: Increased batch translation concurrency from 1 to 3. Added intelligent rate-limiting and 429 backoff for anti-ban protection. Translation speed is now 4x faster.

### 📁 Storage & Security
- **Custom Cache Paths**: Added a new "Cache & Storage" tab. You can now freely customize the storage directories for images, mod info, and translations, saying goodbye to C-drive overflow.
- **Smart Fallback**: If a custom directory becomes unavailable (e.g., external drive unplugged), the app automatically falls back to the default path to prevent missing covers.
- **Force Exit**: Fixed the zombie process bug. Closing the window now instantly terminates all background processes, saving system resources.

### ✨ UI & UX Revolution
- **Dual Themes**: Added global Light and Dark theme switching for eye protection.
- **Advanced Typography**: Support for switching between "SimHei / YouYuan / Microsoft YaHei" fonts. Font size, line spacing, and weight can be independently adjusted.
- **Layout & Toolbar Redesign**: Refactored the global UI skeleton. Search, sorting, and scanning buttons are now compactly aligned, and batch operations are independently partitioned. Completely resolved window scaling and layout jumping issues.
- **Redesigned Details Panel**: Mod descriptions are moved to the top. Action buttons are reorganized by priority, and technical info is collapsed for a better reading experience.

### 🔔 Updates & Notifications
- **Lanzou Cloud Download**: Added a "Lanzou Cloud Download" entry in the update toast (Password: h7dt) for faster downloads in China.
- **Popup Logic Hardened**: Fixed a bug where clicking the backdrop would mistakenly mark release notes as read. You must now click "Got it" to dismiss.

---

## v0.4.0 - 视觉大革命、性能飞跃与模组防呆

这是一次里程碑式的重大更新！我们重构了底层 UI 架构，彻底解决了界面卡顿与布局挤压；大幅提升了翻译速度；新增了数据模组冲突保护；并让软件存储更加灵活。

### 🛡️ 游戏防呆与机制
- **数据模组互斥防呆**：自动识别包含 `.dat` 核心数据的模组（显示 ⚙️ 齿轮角标）。由于游戏机制限制同一时间只能启用一个数据模组，软件现在会在单开、批量开启和应用预设时自动拦截冲突，防止游戏内失效或闪退。

### ⚡ 核心性能提升
- **翻译引擎大提速**：批量翻译并发从 1 路提升至 3 路，加入智能限流与 429 自动退避防封。翻译速度提升 4 倍以上。

### 📁 存储与安全
- **自定义缓存路径**：新增「缓存与存储」设置。支持自由更改“图片”、“模组信息”、“翻译”的存放目录，彻底告别 C 盘爆满。
- **智能防呆回退**：若自定义目录不可用（如移动硬盘拔出），自动回退到默认路径，防止封面加载失败。
- **强制退出机制**：修复了关闭软件后后台进程残留的问题，现在关闭窗口将瞬间彻底结束所有进程，不占用系统资源。

### ✨ 视觉与交互革命
- **双主题支持**：新增全局明暗主题切换，一键无缝切换，白天黑夜都护眼。
- **超强排版引擎**：支持“黑体 / 幼圆 / 微软雅黑”字体切换，字号、行距、粗细皆可独立调节，告别视觉疲劳。
- **布局与工具栏重组**：重构了全局 UI 骨架。搜索框与排序、扫描按钮紧凑贴合，批量操作独立分区。完美解决窗口缩放时的挤压与跳动问题。
- **全新详情面板**：模组描述全面前置，操作按钮按主次重排，“技术信息”折叠收纳，阅读与操作更直观。

### 🔔 更新与提示
- **蓝奏云备用下载**：右下角的“发现新版本”弹窗内新增“蓝奏云高速下载”入口（密码：h7dt），国内下载更顺畅。
- **更新弹窗逻辑加固**：修复了误触关闭遮罩被记录为已读的 Bug，必须点击“我知道了”才会关闭，确保不漏看新特性。

---

# v0.3.5 — 2026-10-31

## v0.3.5 — Performance Boost, Custom Storage & Data Mod Protection

### Game Protection
- **Data Mod Conflict Detection**: mods containing core `.dat` files are detected automatically and marked with a dedicated ⚙️ gear badge.
- **Mutual Exclusion Guard**: the game allows only one Data Mod at a time. Enabling a second one through single toggle, batch enable, or preset apply is now intercepted and skipped automatically, preventing in-game failures and crashes.

### Performance
- **Faster Translation Engine**: batch translation concurrency raised from 1 to 3, with intelligent rate limiting and 429 backoff for anti-ban safety. Translation is now over 4x faster.

### Storage & Configuration
- **Custom Cache Paths**: a new "Cache & Storage" settings tab lets you choose where images, mod info, and translation data are stored, so your C drive no longer fills up.
- **Smart Fallback**: if a custom directory becomes unavailable (for example an unplugged external drive), the app falls back to the default path automatically so cover images keep loading.

### Update Notifications
- **Lanzou Cloud Download**: the update dialog now offers a "Lanzou Cloud fast download" entry (password: h7dt) for smoother downloads in China.
- **Popup Logic Hardened**: fixed a bug where clicking the backdrop dismissed the release notes popup. Only "Got it" now marks the notes as read.

---

## v0.3.5 — 性能飞跃、存储自定义与数据模组防呆

### 游戏防呆
- **数据模组冲突检测**：自动识别包含 `.dat` 核心数据的模组，并在卡片上显示专属 ⚙️ 齿轮角标。
- **互斥保护拦截**：游戏机制限制同一时间只能启用一个数据模组，因此无论是单条启用、批量启用还是应用预设，软件都会自动拦截并跳过多余的数据模组，避免游戏内失效或闪退。

### 性能优化
- **翻译引擎提速**：批量翻译并发从 1 路提升至 3 路，并加入智能限流与 429 退避防封，翻译速度提升 4 倍以上。

### 存储与配置
- **自定义缓存路径**：新增「缓存与存储」设置，可自定义图片、模组信息、翻译数据的存放目录，告别 C 盘爆满。
- **智能防呆回退**：若自定义目录不可用（例如移动硬盘被拔出），自动回退到默认路径，确保封面正常加载。

### 更新提示
- **蓝奏云下载**：更新弹窗内新增「蓝奏云高速下载」入口（密码：h7dt），国内下载更顺畅。
- **弹窗逻辑加固**：修复了点击遮罩会误将更新说明标记为已读的 Bug，现在必须点击「我知道了」才会记录已读。

---

# v0.3.4 — 2026-10-31

## v0.3.4 — UI & UX Revolution

### New Visual System
- **Light Mode Added**: a global theme switcher for seamless toggling between dark and light modes. Easy on the eyes, day or night.
- **Advanced Typography Engine**: switch between SimHei / YouYuan / Microsoft YaHei, with font size, line spacing and weight adjustable independently to eliminate visual fatigue.
- **Responsive Modular Layout**: the global UI skeleton was refactored to fully solve window scaling, squeezing and jumping issues. The search box and toolbar are now more compact and professional.

### Login & Security Optimization
- **User-Controlled Persistent Login**: new "Remember me for 7 days" toggle.
  - Benefit: when enabled, credentials are stored locally with DPAPI encryption, so restarting the app is instant.
  - Risk: credentials stay on disk for 7 days. Do NOT enable this on public or shared computers.
  - Default strategy: disabled by default for maximum security out of the box. When disabled, restarting triggers a silent Microsoft SSO verification that takes a few seconds.

### Experience & Extensions
- **Redesigned Details Panel**: mod descriptions moved to the top, action buttons reorganized by priority, and "Technical Info" collapsed for a more intuitive experience.
- **Startup Update Popup**: after a major update the app shows the release notes on launch, so no new feature is missed.
- **Built-in Update History**: browse the changelog of all historical versions anytime in Settings - About.
- **Lanzou Cloud Backup Download**: a Lanzou Cloud entry in the About section for faster downloads in China.

### Fixes & Improvements
- **Indexing Mechanism Optimization**: when local indexing is disabled in settings, the "Go to Settings" banner is hidden automatically instead of nagging repeatedly.
- Optimized card rendering on both local and online pages, completely resolving physical jitter when switching categories.
- Refactored the underlying business logic for faster performance and lower memory usage.

---

## v0.3.4 — 视觉与体验大革命

### 全新视觉系统
- **明亮模式上线**：新增全局明暗主题切换，支持一键无缝切换，白天黑夜都护眼。
- **超强排版引擎**：支持「黑体 / 幼圆 / 微软雅黑」字体切换，字号、行距、粗细皆可独立调节，彻底告别视觉疲劳。
- **响应式模块化布局**：重构了全局 UI 骨架，完美解决窗口缩放时的挤压与跳动问题，搜索框与工具栏布局更加紧凑专业。

### 登录与安全机制优化
- **持久登录自主可控**：新增「记住登录 7 天」开关。
  - 好处：开启后，登录凭证以 DPAPI 加密形式保存在本机，重启软件无需再次验证，秒开即用。
  - 风险：凭证会落盘 7 天，请勿在公共电脑上开启。
  - 默认策略：该功能默认关闭，保障默认状态下的最高安全性；关闭时，重启软件会自动通过微软 SSO 进行静默验证（耗时数秒）。

### 体验与扩展
- **全新详情面板**：模组描述全面前置，操作按钮按主次重排，「技术信息」折叠收纳，阅读与操作更直观。
- **首启更新弹窗**：每次大版本更新后，软件启动会自动展示新特性说明，不再错过任何更新。
- **内置更新历史**：在「设置 - 关于」中可随时查看所有历史版本的更新日志。
- **蓝奏云备用下载**：在「关于」页提供蓝奏云网盘入口，方便国内用户高速获取资源。

### 修复与优化
- **索引机制优化**：当在设置中关闭本地索引时，页面顶部的「前往开启」残留横幅会自动隐藏，不再反复打扰。
- 优化了本地与在线页面的卡片渲染逻辑，彻底解决切换分类时的物理抖动。
- 重构了底层业务逻辑代码，软件运行速度更快，内存占用更低。

---

# v0.3.3 — 2026-10-30

Optimized module sorting

优化了模组排序

---

# v0.3.2 — 2026-10-30

## v0.3.2 - Local Chinese Search & Batch Tools

### Local Chinese search (new)
- **Two separate search boxes**: the top bar only does official search and fires only on Enter / "Search". A new local box above the mod grid searches Chinese titles and authors with a 300 ms debounce and **zero network requests**; results render in the same card grid.
- **Search while indexing**: local search queries both the index being built and everything already cached, so hits appear immediately instead of waiting for the full crawl.
- **Live index status**: 🟡 syncing (N / M collected) · 🟢 ready · 🔴 failed, please sign in · ⚪ disabled — pushed from the backend in real time.
- **Safer background sync**: the index is capped at 100,000 mods; on an expired cookie (401) the crawler stops immediately instead of retrying, and resumes automatically after you sign in again.

### One-click mod toggles
- An enable/disable switch on every card, plus "Enable all / Disable all" in the toolbar for the current filtered list. The whole batch is written to `mod-status.json` once, behind a confirmation dialog.

### Batch title translation
- Settings → Translation: translate the English titles of indexed mods, one request per second, resumable and stoppable at any time. Results are cached locally.

### Settings
- Settings → General now has two switches, both **off by default**: "Local Chinese search & auto indexing" and "Local search box on the online page".
- Existing caches, favorites and presets need no migration; missing `settings.json` fields fall back to defaults.

---

## v0.3.2 - 本地中文搜索与批量工具

### 本地中文搜索（全新）
- **双搜索框**：顶栏只负责官方搜索，回车或点「搜索」才会发请求；列表上方新增本地搜索框，用中文标题 / 作者检索，300ms 防抖、**完全不发网络请求**，结果直接渲染进原卡片网格。
- **边爬边搜**：本地搜索同时查询正在建立的索引和已缓存的所有条目，不用等全部爬完就能出结果。
- **索引状态实时可见**：🟡 同步中（已收集 N / M）· 🟢 已就绪 · 🔴 同步失败请先登录 · ⚪ 未开启。
- **后台同步更安全**：索引上限 10 万条；Cookie 过期（401）时立即停止而非反复重试，重新登录后自动续爬。

### 模组一键开关
- 每张卡片右下角可直接启用 / 禁用；工具栏可对当前筛选结果「全部启用 / 全部禁用」，整批只写一次 `mod-status.json`，并带二次确认。

### 批量翻译标题
- 设置 → 翻译：单线程每秒 1 条翻译索引里的英文标题，可随时停止、断点续跑，译文存本地。

### 设置
- 设置 → 通用新增两个开关，**默认都关闭**：「本地中文搜索与自动索引」和「在线页的本地搜索框」。
- 已有缓存、收藏与预设数据无需迁移；`settings.json` 缺字段自动按默认值处理。

---

> 完整说明 / Full documentation: [README.zh.md](README.zh.md) · [README.md](README.md)

---

# v0.3.1 — 2026-10-30

## v0.3.1 - Update Check Fix

- **Fixed Excessive Update Requests**: The app no longer contacts GitHub on every launch. Automatic update checks are now limited to once every 24 hours.

- **Manual Check Unchanged**: Clicking "Check for Updates" still queries GitHub immediately.

---

## v0.3.1 - 更新检查修复

- **修复频繁请求更新**：不再每次启动都访问 GitHub，自动检查限制为 24 小时最多一次。

- **手动检查保持即时**：在设置中点「检查更新」仍然立即请求。

---

> 完整说明 / Full documentation: [README.zh.md](README.zh.md) · [README.md](README.md)

---

# v0.3.0 — 2026-10-30

## v0.3.0 - Translation and Fast Cache Version

🌐 **One-Click Module Translation**: Supports Chinese / multiple languages, powered by the free Google / MyMemory APIs, with translation results cached permanently on your machine.

⚡ **Instant, Cache-Backed Startup**: Online and local mods now share a dual image + text cache, so you can switch categories and browse covers instantly — even offline.

🔒 **Non-Commercial Use Only**: The project is now released under the PolyForm Noncommercial license to protect the author's rights.

---

## v0.3.0 - 多语言翻译并缓存

🌐 **模组一键翻译**：支持多语言，基于 Google / MyMemory 免费接口，翻译结果永久缓存在本地。

⚡ **无痕秒开**：在线与本地模组全面接入图文双缓存，断网也能秒切分类、浏览封面。

🔒 **禁止商业使用**：采用 PolyForm Noncommercial 协议，保护作者权益。

---

> 完整说明 / Full documentation: [README.zh.md](README.zh.md) · [README.md](README.md)

---

# v0.2.3 — 2026-10-30 — v0.2.3 Update

bug fix

---

# v0.2.2 — 2026-10-30

模组收藏功能，不用担心找不到心仪的模组
在线模组缓存到本地，丝滑体验

Module collection feature, no need to worry about not finding your favorite modules. 
Online modules are cached locally for a smooth experience.

---

# v0.2.1 — 2026-10-29

Reduced the update check cooldown from 60s to 15s for a smoother experience.

Removed verbose developer notes from the mod detail panel to keep the UI clean.

将更新检查从60s降为15s以获得更平稳的体验.

从mod细节面板上移除了开发者笔记,以保持UI清洁.

---

# v0.2.0 — 2026-10-29 — v0.2.0 - Drag & Drop Sorting & Update Checker

## What's Changed in v0.2.0

### ✨ New Features
- **Drag & Drop Sorting**: You can now reorder your mods in the "Sort Mode" to adjust load priority (`Priority`).
- **Update Checker (Software & Mods)**: Added a new Settings panel (⚙️). You can now check for software updates and batch-check for mod updates.
- **Preset Overwrite**: Applying a preset now completely overwrites your current config instead of merging, preventing mod conflicts.
- **Full i18n Support**: Added an auto-loading language system (English/Chinese built-in).

### 🐛 Bug Fixes
- Fixed a critical issue where downloaded mods in `local/` were being incorrectly auto-subscribed by the game. Local mods now have `WorkshopID=0` and no ID prefix, completely isolated from the game's server sync.
- Fixed mod file deletion leaving empty folders or missing `mod-status.json` records.

---

## v0.2.0 更新日志

### ✨ 新增功能
- **拖拽排序**：新增“排序模式”，支持直接拖拽卡片调整模组加载优先级（Priority）。
- **双端更新检测**：全新设置面板（⚙️）上线，支持一键检查软件更新，以及批量检测本地模组是否有新版本。
- **预设覆盖逻辑修复**：应用预设时改为“覆盖式”，不再追加，彻底解决模组冲突。
- **全量多语言架构**：支持丢入语言文件即自动识别，内置中英双语。

### 🐛 重要修复
- **彻底解决反向同步 Bug**：此前下载到 `local` 目录的模组会被游戏误认为官方订阅。现在本地模组的 `WorkshopID` 强制为 `0`，且去除文件夹 ID 前缀，游戏彻底不再干预。
- 修复了卸载模组时残留空文件夹或未清理 `mod-status.json` 记录的问题。

---

# v0.1.1 — 2026-10-29

模组排序功能
Module Sorting Function

---

# v0.1.0 — 2026-10-28 — v0.1.0 - Initial Release

# AoE2 Mod Manager v0.1.0 (Initial Release)

A modern, open-source third-party mod manager for **Age of Empires II: Definitive Edition**. 

### ✨ Key Features
- **Seamless Download & Localization**: Browse 40,000+ official mods online and download them directly into your `local` folder. No need to launch the game!
- **Smart Game Recognition**: Automatically generates `info.json` and updates `mod-status.json` so the game recognizes your mods immediately.
- **Preset System**: Save your mod configurations and restore them with one click after game updates.
- **Fully Internationalized**: English and Chinese support out-of-the-box.
- **Safe & Read-only**: Never destroys your game files. Automatic backups before modifying status.

### 📥 Installation
- **Installer**: Download `AoE2 Mod Manager_0.1.0_x64-setup.exe` and run it.
- **Portable**: Download `AoE2ModManager-0.1.0-win-x64-portable.zip`, extract it anywhere, and run the `.exe`.

*(Note: The app is currently unsigned. Windows SmartScreen may show a warning. Click "More info" -> "Run anyway".)*

---

# 帝国时代 II · 模组管理器 v0.1.0 (首发版)

一个现代、开源、第三方的《帝国时代 II：决定版》模组管理器。

### ✨ 核心功能
- **免进游戏，一键安装**：在线浏览 4 万+ 官方模组并直接下载至本地。游戏秒识别，无需在游戏内等待下载。
- **智能游戏识别**：自动生成 `info.json` 并更新 `mod-status.json`，进游戏直接启用。
- **预设批量恢复**：游戏更新导致模组全禁用？一键恢复你之前保存的模组配置。
- **原生多语言**：自带中英双语，支持极速扩展新语言。
- **安全防呆**：只读保护，修改前自动备份，绝不损坏你的原版游戏文件。

### 📥 安装方式
- **安装版**：下载 `AoE2 Mod Manager_0.1.0_x64-setup.exe` 并运行。
- **免安装版**：下载 `AoE2ModManager-0.1.0-win-x64-portable.zip`，解压后直接运行 `aoe2-mod-manager.exe`。

*(注意：软件暂无数字签名，Windows 可能会弹出 SmartScreen 拦截，请点击“更多信息” -> “仍要运行”。)*

---
