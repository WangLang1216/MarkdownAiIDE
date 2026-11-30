/**
 * 统一下拉选择器的数据结构：主标题 + 副标题 + 图标，与「切换模型」弹层一致。
 */

export interface PickerOption<T extends string = string> {
  value: T
  /** 主标题，例如「OpenAI 兼容」「仅此文档」 */
  label: string
  /** 副标题，说明用途或具体服务；留空只显示主标题 */
  description?: string
  /** 左侧线性图标名（见 lib/icons.ts） */
  icon?: string
  /** 当前不可选；仍展示，但降低透明度并跳过键盘焦点 */
  disabled?: boolean
  /** 不可选时的悬停说明 */
  disabledHint?: string
}
