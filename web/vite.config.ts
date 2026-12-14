import { defineConfig, type Plugin } from 'vite';
import { cp, mkdir, readFile } from 'node:fs/promises';
import { resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { svelte } from '@sveltejs/vite-plugin-svelte';

/** Keep PDF.js auxiliary requests on the application's own origin in dev and production. */
function pdfAssets(): Plugin {
  const source = fileURLToPath(new URL('./node_modules/pdfjs-dist/', import.meta.url));
  const directories = ['cmaps', 'standard_fonts', 'wasm'];
  let outDir: string;
  return {
    name: 'pdfjs-assets',
    configResolved(config) { outDir = resolve(config.root, config.build.outDir, 'pdfjs'); },
    async closeBundle() {
      await mkdir(outDir, { recursive: true });
      await Promise.all(directories.map((name) => cp(resolve(source, name), resolve(outDir, name), { recursive: true })));
    },
    configureServer(server) {
      server.middlewares.use('/pdfjs/', async (req, res, next) => {
        try {
          const path = decodeURIComponent(new URL(req.url ?? '/', 'http://localhost').pathname).replace(/^\/+/, '');
          const file = resolve(source, path);
          if (!directories.some((name) => file.startsWith(resolve(source, name) + sep))) return next();
          const data = await readFile(file);
          res.setHeader('Content-Type', file.endsWith('.wasm') ? 'application/wasm' : file.endsWith('.js') ? 'text/javascript' : 'application/octet-stream');
          res.end(data);
        } catch {
          res.statusCode = 404;
          res.end('PDF resource not found');
        }
      });
    },
  };
}

export default defineConfig({
  plugins: [svelte(), pdfAssets()],
  server: {
    port: 5173,
    fs: { allow: ['.', '../calendar/src/lib'] },
    proxy: { '/api': 'http://localhost:8080', '/auth': 'http://localhost:8080' },
  },
  build: { target: 'es2022', chunkSizeWarningLimit: 2000 },
});
