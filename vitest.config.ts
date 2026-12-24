import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

// 前端单测入口（npm test）。与 vite.config.ts 分开：不带多页面入口和 Tauri dev 端口设置，
// 也不参与生产构建。测试数据用 Rust serde 实际序列化的样本（src/__fixtures__/），
// 经真实的 src/ipc.ts 与组件渲染路径消费。
export default defineConfig({
  plugins: [react()],
  test: {
    environment: "jsdom",
    // Load the actual rules for the widget's drag/slide regression tests.
    css: { include: [/widget\.css\?raw$/] },
    include: ["src/**/*.test.{ts,tsx}"],
    setupFiles: ["src/test/setup.ts"],
    clearMocks: true,
    restoreMocks: true,
  },
});
