import { lazy, Suspense, useEffect, useLayoutEffect, useState } from "react";
import { BubblePage } from "./pages/bubble/BubblePage";
import { PetPage } from "./pages/pet/PetPage";
import { SettingsWindowReady } from "./settingsWindowBootstrap";

const SettingsPage = lazy(() => import("./pages/settings/SettingsPage")
  .then(({ SettingsPage }) => ({ default: SettingsPage })));

type RouteKey = "pet" | "settings" | "bubble";

function resolveRoute(): RouteKey {
  const hash = window.location.hash.replace(/^#\/?/, "").toLowerCase();
  if (hash === "bubble") return "bubble";
  return hash.startsWith("settings") ? "settings" : "pet";
}

export function App() {
  const [route, setRoute] = useState<RouteKey>(resolveRoute);

  useEffect(() => {
    const onHashChange = () => setRoute(resolveRoute());
    window.addEventListener("hashchange", onHashChange);
    return () => window.removeEventListener("hashchange", onHashChange);
  }, []);

  useLayoutEffect(() => {
    if (route !== "bubble") return;
    const { documentElement, body } = document;
    documentElement.classList.add("bubble-route");
    body.classList.add("bubble-route");
    return () => {
      documentElement.classList.remove("bubble-route");
      body.classList.remove("bubble-route");
    };
  }, [route]);

  if (route === "bubble") return <BubblePage />;
  if (route === "settings") {
    return <Suspense fallback={null}><SettingsPage /><SettingsWindowReady /></Suspense>;
  }
  return <PetPage />;
}
