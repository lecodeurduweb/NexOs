import react from '@vitejs/plugin-react';
import {defineConfig} from 'vite';

// NexOS Control is served by the embedded Web Admin from the FAT32 SD boot
// partition (/disk/control/). FAT32 root entries use 8.3 names, so the bundle
// is emitted FLAT (no assets/ subdirectory) with short filenames.
export default defineConfig({
  plugins: [react()],
  base: '/control/',
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    assetsInlineLimit: 0,
    cssCodeSplit: false,
    rollupOptions: {
      output: {
        entryFileNames: 'index.js',
        assetFileNames: 'control[extname]',
      },
    },
  },
});
