import React from "react";
import ReactDOM from "react-dom/client";
import "./global.css";
import "./i18n";
import { startScrollbarAutoHide } from "./utils/scrollbarAutoHide";

// The floating desktop widget is a separate frameless window loaded from
// index.html?float=1; everything else is the main app shell.
const isFloat = new URLSearchParams(location.search).has("float");

async function bootstrap() {
  startScrollbarAutoHide();
  const mod = isFloat ? await import("./FloatingWidget") : await import("./App");
  const Root = mod.default;
  ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
    <React.StrictMode>
      <Root />
    </React.StrictMode>
  );
}

bootstrap();
