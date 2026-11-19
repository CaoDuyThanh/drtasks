import { Outlet, useLocation } from "react-router-dom";
import { AppHeader } from "@/components/AppHeader";
import { ConnectionBanner } from "@/components/ConnectionBanner";
import { LiveAnnouncer } from "@/components/LiveAnnouncer";
import { SessionsPanel } from "@/components/SessionsPanel";
import { TaskDrawer } from "@/components/TaskDrawer";

/** What every page sits in: the header, the connection banner, the page, the sessions panel and the drawer. */
export function Shell() {
  const { pathname } = useLocation();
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
