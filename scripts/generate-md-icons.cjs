/**
 * 生成 Markdown 文稿图标：把 resources/md-icons/*.svg 渲染成多尺寸 ICO。
 * 运行：env -u ELECTRON_RUN_AS_NODE ./node_modules/.bin/electron scripts/generate-md-icons.cjs [--sheet]
 * 说明：
 * - 用 Electron 自带 Chromium 逐尺寸渲染矢量，避免引入图形依赖；16px 直接按 16px 渲染，
 *   缩小出来的字号才清晰。必须强制 DPR=1，否则 capturePage 会按系统缩放返回。
 * - ICO 内每帧直接存 PNG（Vista 起支持任意尺寸的 PNG 帧），不写 DIB，省掉预乘 alpha 的坑。
 * - --sheet 额外输出放大对照图，便于人工检查 16/32/48 下的可辨识度。
 */

const { app, BrowserWindow, screen } = require('electron')
const { readFile, writeFile, readdir, mkdir } = require('node:fs/promises')
const { join } = require('node:path')

app.disableHardwareAcceleration()
app.commandLine.appendSwitch('force-device-scale-factor', '1')

const DIR = join(__dirname, '../resources/md-icons')
const SHEET_DIR = join(__dirname, '../.screenshots/md-icons')
const SIZES = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256]

/** 把多张 PNG 拼成 ICO：ICONDIR + n 个 ICONDIRENTRY + 各帧 PNG 数据 */
function buildIco(frames) {
  const count = frames.length
  const header = Buffer.alloc(6)
  header.writeUInt16LE(0, 0)
  header.writeUInt16LE(1, 2)
  header.writeUInt16LE(count, 4)
  const entries = Buffer.alloc(16 * count)
  let offset = 6 + 16 * count
  frames.forEach((frame, index) => {
    const base = index * 16
    entries.writeUInt8(frame.size >= 256 ? 0 : frame.size, base)
    entries.writeUInt8(frame.size >= 256 ? 0 : frame.size, base + 1)
    entries.writeUInt8(0, base + 2)
    entries.writeUInt8(0, base + 3)
    entries.writeUInt16LE(1, base + 4)
    entries.writeUInt16LE(32, base + 6)
    entries.writeUInt32LE(frame.png.length, base + 8)
    entries.writeUInt32LE(offset, base + 12)
    offset += frame.png.length
  })
  return Buffer.concat([header, entries, ...frames.map((frame) => frame.png)])
}

/** 生成一张对照图：每个图标按 1×/2×/3×/8× 放大排列，方便肉眼看小尺寸 */
function buildSheet(icons) {
  const cells = icons
    .map(
      (icon) => `<div class="row"><span class="name">${icon.id}</span>
      ${[16, 32, 48, 128]
        .map(
          (size) =>
            `<span class="cell" style="width:${size}px;height:${size}px">${icon.svg
              .replace(/width="512" height="512"/, `width="${size}" height="${size}"`)
              .replace('<svg ', `<svg width="${size}" height="${size}" `)}</span>`
        )
        .join('')}
      </div>`
    )
    .join('')
  return `<!doctype html><html><head><meta charset="utf-8"><style>
    body{margin:0;padding:24px;background:#f4f6f2;font:12px/1.4 "Segoe UI",sans-serif;color:#2b332d}
    .row{display:flex;align-items:center;gap:22px;margin-bottom:18px;background:#fff;border:1px solid #e2e8dd;border-radius:10px;padding:12px}
    .name{width:150px;font-weight:600}
    .cell{display:flex;align-items:center;justify-content:center;background:#fff}
    .cell svg{display:block}
  </style></head><body>${cells}</body></html>`
}

app.whenReady().then(async () => {
  const files = (await readdir(DIR)).filter((name) => name.endsWith('.svg')).sort()
  const icons = []
  for (const file of files) {
    icons.push({ id: file.replace(/\.svg$/, ''), svg: await readFile(join(DIR, file), 'utf8') })
  }

  const window = new BrowserWindow({
    width: 512,
    height: 512,
    show: false,
    frame: false,
    transparent: true,
    webPreferences: { offscreen: true, sandbox: true }
  })
  window.webContents.setZoomFactor(1)

  const render = async (svg, size) => {
    const scaled = svg
      .replace(/width="512" height="512"/, `width="${size}" height="${size}"`)
      .replace('<svg ', `<svg width="${size}" height="${size}" `)
    const html = `<!doctype html><html><body style="margin:0;background:transparent"><style>html,body{margin:0;padding:0;width:${size}px;height:${size}px;overflow:hidden;background:transparent}svg{display:block}</style>${scaled}</body></html>`
    window.setContentSize(size, size)
    await window.loadURL(`data:text/html;charset=utf-8,${encodeURIComponent(html)}`)
    await new Promise((resolve) => setTimeout(resolve, 220))
    const image = await window.webContents.capturePage({ x: 0, y: 0, width: size, height: size })
    return image.resize({ width: size, height: size, quality: 'best' }).toPNG()
  }

  for (const icon of icons) {
    const frames = []
    for (const size of SIZES) frames.push({ size, png: await render(icon.svg, size) })
    const target = join(DIR, `${icon.id}.ico`)
    await writeFile(target, buildIco(frames))
    console.log('ico written:', target, `(${SIZES.join('/')})`)
  }

  if (process.argv.includes('--sheet')) {
    await mkdir(SHEET_DIR, { recursive: true })
    await window.setContentSize(760, 980)
    await window.loadURL(`data:text/html;charset=utf-8,${encodeURIComponent(buildSheet(icons))}`)
    await new Promise((resolve) => setTimeout(resolve, 400))
    const image = await window.webContents.capturePage()
    await writeFile(join(SHEET_DIR, 'sheet.png'), image.toPNG())
    console.log('sheet written:', join(SHEET_DIR, 'sheet.png'))
  }

  void screen
  app.quit()
})
