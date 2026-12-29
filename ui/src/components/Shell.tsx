import { Outlet, useLocation, useNavigate, useNavigationType, useSearchParams } from "react-router-dom";
import { AppHeader } from "@/components/AppHeader";
import { ConnectionBanner } from "@/components/ConnectionBanner";
import { LiveAnnouncer } from "@/components/LiveAnnouncer";
import { SessionsPanel } from "@/components/SessionsPanel";
import { TaskDrawer } from "@/components/TaskDrawer";
import { useEffect, useRef } from "react";
import { browserStorage, queryGroupsForPath, rememberGroups, restoreRememberedGroups } from "@/lib/rememberedQuery";
import { storedProject } from "@/lib/project";

/** What every page sits in: the header, the connection banner, the page, the sessions panel and the drawer. */
export function Shell() {
  const location = useLocation();
  const { pathname } = location;
  const [params] = useSearchParams();
  const navigate = useNavigate();
  const navigationType = useNavigationType();
  const previousPath = useRef<string | null>(null);
  useEffect(() => {
    const groups = queryGroupsForPath(pathname);
    if (groups.length === 0) {
      previousPath.current = pathname;
      return;
    }
    const storage = browserStorage();
    const pageNavigation = !!(location.state && typeof location.state === "object" && (location.state as { drtasksPageEntry?: boolean }).drtasksPageEntry);
    const firstEntry = previousPath.current === null;
    if (!firstEntry && navigationType === "POP") {
      previousPath.current = pathname;
      rememberGroups(params, groups, storage);
      return;
    }
    if (!firstEntry && previousPath.current === pathname && !pageNavigation) {
      rememberGroups(params, groups, storage);
      return;
    }
    previousPath.current = pathname;
    const restored = restoreRememberedGroups(params, groups, storage);
    const project = storedProject();
    if (!params.has("project") && project) restored.set("project", project);
    if (restored.toString() !== params.toString() || pageNavigation) {
      const search = restored.toString();
      navigate({ pathname, search: search ? `?${search}` : "", hash: location.hash }, { replace: true, state: null });
    }
  }, [location, navigationType, navigate, params, pathname]);
  return (
    <>
      <a
        href="#main"
        className="sr-only focus:not-sr-only focus:absolute focus:left-2 focus:top-2 focus:z-50 focus:rounded-md focus:bg-background focus:p-2 focus:ring-2 focus:ring-ring"
      >
        Skip to content
      </a>
      <AppHeader />
      <ConnectionBanner />
      <div className="flex flex-col lg:flex-row lg:items-start">
        <div id="main" tabIndex={-1} className="min-w-0 flex-1 focus:outline-none">
          <Outlet />
        </div>
        {pathname !== "/sessions" && pathname !== "/dashboard" && <SessionsPanel />}
      </div>
      <TaskDrawer />
      <LiveAnnouncer />
    </>
  );
}
