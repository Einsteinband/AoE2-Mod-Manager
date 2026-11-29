/**
 * 在线排序方向切换按钮的显示规则。
 *
 * 只对“服务端页序或本地子集排序能明确表达方向”的两个字段显示：
 * - `createDate`：发布时间，DESC 为最新在前，ASC 为最早在前；
 * - `fileSize`：文件大小，当前由前端对已加载子集排序。
 *
 * 其余字段（recentpopular / popular / rating / lastUpdate / modName / creatorName）
 * 继续保留排序选项本身，但不显示方向按钮；不要用界面文案判断字段。
 */
export const ONLINE_ORDER_TOGGLE_SORTS = ["createDate", "fileSize"] as const;

export function supportsOnlineOrderToggle(sort: string): boolean {
  return (ONLINE_ORDER_TOGGLE_SORTS as readonly string[]).includes(sort);
}
