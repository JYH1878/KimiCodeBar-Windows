/** 面板 chrome 高度：上下 padding 18 + 两条 flex gap 20 - 底栏 margin-top 2（styles.css .panel/.footer） */
const PANEL_CHROME_PX = 36;

/** 由某页 .page-body 实测高算目标窗口逻辑高（内容 + 翻页圆点 + 底栏 + chrome）。
 *  用 getBoundingClientRect 取小数值、向上取整后 +5 逻辑像素兜底：
 *  逻辑高 × DPI 缩放比存在半像素舍入竞争（614.3 × 1.75 = 1075.5 物理像素，向下舍入
 *  会让 .page 冒出亚像素溢出滚动条），+5 逻辑像素（肉眼不可见）保证恒不溢出 */
export function pageDesiredHeight(pageBody: HTMLElement): number | null {
  // Switching overview tabs can briefly leave just the loading label.
  // Never save or animate to that intermediate height.
  if (pageBody.querySelector("[data-usage-loading]")) return null;
  const dots = document.querySelector(".pager-dots");
  const footer = document.querySelector(".footer");
  const dotsH = dots instanceof HTMLElement ? dots.getBoundingClientRect().height : 0;
  const footerH = footer instanceof HTMLElement ? footer.getBoundingClientRect().height : 0;
  return Math.ceil(pageBody.getBoundingClientRect().height + dotsH + footerH + PANEL_CHROME_PX) + 5;
}
