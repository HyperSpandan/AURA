import { QueryClientProvider } from '@tanstack/react-query';
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { createHashRouter, RouterProvider } from 'react-router';
import { queryClient } from '@/lib/queryClient';
import { routes } from '@/routes';
import '@/styles/global.css';

const router = createHashRouter(routes);

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>
  </StrictMode>,
);

if (typeof window !== 'undefined' && 'serviceWorker' in navigator && import.meta.env.PROD) {
  const inTauri = '__TAURI_INTERNALS__' in window;
  window.addEventListener('load', () => {
    if (inTauri) {
      // Desktop bundles assets locally; an active SW on WebView2 (http://tauri.localhost/)
      // can hijack navigation on subsequent launches and hit localhost:80 (e.g. IIS).
      void navigator.serviceWorker.getRegistrations().then((regs) => {
        for (const reg of regs) void reg.unregister();
      });
      return;
    }
    const swUrl = `${import.meta.env.BASE_URL}sw.js`;
    navigator.serviceWorker
      .register(swUrl)
      .then((registration) => {
        // Check for updates on every page load
        void registration.update();
      })
      .catch(() => {
        // SW registration fallback
      });
  });
}
