import { resolve } from 'node:path'
import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

/**
 * Tauri 构建专用渲染端配置：保留 Vue + CodeMirror 前端，
 * 通过 `src/renderer/lib/tauriApi.ts` 适配 Rust 主进程 commands/事件。
 */
export default defineConfig({
  root: resolve('src/renderer'),
  base: './',
  resolve: {
    alias: {
      '@shared': resolve('src/shared'),
      '@renderer': resolve('src/renderer')
    }
  },
  plugins: [vue()],
  clearScreen: false,
  server: {
    host: '127.0.0.1',
    port: 1420,
    strictPort: true
  },
  build: {
    // 保留历史带哈希资源：入口 index.html 每次引用新文件名，避免大目录清理受限
    outDir: resolve('out/renderer'),
    emptyOutDir: false,
    target: 'es2021',
    rollupOptions: {
      input: resolve('src/renderer/index.html')
    }
  }
})
