// ESLint 扁平配置：TS/React 源码 lint（CI 门禁之一）
import js from "@eslint/js";
import tseslint from "typescript-eslint";
import reactHooks from "eslint-plugin-react-hooks";

export default tseslint.config(
  { ignores: ["dist", "src-tauri", "node_modules", "scripts", "target"] },
  js.configs.recommended,
  ...tseslint.configs.recommended,
  {
    files: ["src/**/*.{ts,tsx}"],
    ignores: ["src/ipc.ts"],
    rules: {
      "no-restricted-imports": ["error", { paths: [{
        name: "@tauri-apps/api/core",
        importNames: ["invoke"],
        message: "Use a typed command exported from src/ipc.ts.",
      }] }],
    },
  },
  {
    files: ["src/**/*.{ts,tsx}"],
    plugins: { "react-hooks": reactHooks },
    languageOptions: {
      globals: {
        window: "readonly",
        document: "readonly",
        navigator: "readonly",
        console: "readonly",
        setInterval: "readonly",
        clearInterval: "readonly",
        setTimeout: "readonly",
        clearTimeout: "readonly",
        Promise: "readonly",
      },
    },
    rules: {
      ...reactHooks.configs.recommended.rules,
      "no-restricted-syntax": ["error", {
        selector: "MemberExpression[property.name='__TAURI__'], Literal[value='__TAURI__']",
        message: "Import isTauri from ipc.ts. The global Tauri API is disabled.",
      }],
      "@typescript-eslint/no-unused-vars": ["error", { argsIgnorePattern: "^_" }],
    },
  }
);
