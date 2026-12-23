import { lazy, StrictMode, Suspense } from "react";
import { createRoot } from "react-dom/client";
import { getCurrentWindow } from "@tauri-apps/api/window";

// Each window loads only its own bundle: the pill stays small and quick to show.
const isPill = "__TAURI_INTERNALS__" in window && getCurrentWindow().label === "pill";
const Root = isPill ? lazy(() => import("./PillApp")) : lazy(() => import("./App"));

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <Suspense fallback={null}>
      <Root />
    </Suspense>
  </StrictMode>,
);
