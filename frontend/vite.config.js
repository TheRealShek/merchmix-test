import { defineConfig, loadEnv } from 'vite'

export default defineConfig(({ mode }) => {
  const { PORT = '3000' } = loadEnv(mode, '..', 'PORT')
  const proxy = {
    '^/api/(auth|tasks)(/|$)': {
      target: 'http://127.0.0.1:' + PORT,
      rewrite: (path) => path.replace(/^\/api/, ''),
    },
  }

  return {
    esbuild: { jsx: 'automatic' },
    server: { host: '127.0.0.1', proxy },
    preview: { host: '127.0.0.1', proxy },
  }
})
