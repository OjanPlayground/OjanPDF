import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import tailwindcss from '@tailwindcss/vite'

export default defineConfig({
  plugins: [vue(), tailwindcss()],
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true, // Tauri devUrl expects this port
    proxy: { '/api': 'http://localhost:8080', '/health': 'http://localhost:8080' },
  },
})
