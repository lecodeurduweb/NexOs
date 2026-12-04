import react from '@vitejs/plugin-react';
import path from 'path';
import {defineConfig} from 'vite';

// NexOS Control is served by the embedded Web Admin from the FAT32 SD boot
// partition (/disk/control/). FAT32 root entries use 8.3 names, so the bundle
// is emitted FLAT (no assets/ subdirectory) with short hashed filenames.
export default defineConfig({
  plugins: [react()],
  base: './',
  resolve: {
    alias: {
      '@': path.resolve(__dirname, '.'),
    },
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    assetsInlineLimit: 0,
    cssCodeSplit: false,
    rollupOptions: {
      output: {
        entryFileNames: '[name].js',
        chunkFileNames: '[hash].js',
        assetFileNames: '[hash][extname]',
      },
    },
  },
});
