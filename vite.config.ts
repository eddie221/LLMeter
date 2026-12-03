import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    // When the UI is opened in a plain browser during development, forward API calls to the
    // LLMeter server (default port; change if you moved it in Settings).
    proxy: { '/web': 'http://127.0.0.1:1234' },
  },
  envPrefix: ['VITE_', 'TAURI_'],
});
