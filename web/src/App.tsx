import { useEffect, useState } from "react";
import { PetPage } from "./pages/pet/PetPage";
import { SettingsPage } from "./pages/settings/SettingsPage";

type RouteKey = "pet" | "settings";

function resolveRoute(): RouteKey {
  const hash = window.location.hash.replace(/^#\/?/, "").toLowerCase();
  return hash.startsWith("settings") ? "settings" : "pet";
}

export function App() {
  const [route, setRoute] = useState<RouteKey>(resolveRoute);

  useEffect(() => {
    const onHashChange = () => setRoute(resolveRoute());
    window.addEventListener("hashchange", onHashChange);
    return () => window.removeEventListener("hashchange", onHashChange);
  }, []);

  if (route === "settings") {
    return <SettingsPage />;
  }
  return <PetPage />;
}
