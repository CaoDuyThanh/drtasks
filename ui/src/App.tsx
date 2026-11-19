import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { BrowserRouter, Route, Routes } from "react-router-dom";
import { Shell } from "@/components/Shell";
import { LiveProvider } from "@/lib/live";
import { Backlog } from "@/pages/Backlog";
import { Dashboard } from "@/pages/Dashboard";
import { Gantt } from "@/pages/Gantt";
import { Kanban } from "@/pages/Kanban";
import { NotFound } from "@/pages/NotFound";
import { Sessions } from "@/pages/Sessions";
import { TaskPage } from "@/pages/TaskPage";

// Data is refetched because the change stream said so (or the window regained focus): there is no
// polling interval. (`useSessions` has one slow poll, for `last_seen` only.)
const client = new QueryClient({
  defaultOptions: { queries: { staleTime: 30_000, retry: 2 } },
});

/** The pages. Everything is below `Shell`. */
export function AppRoutes() {
  return (
    <Routes>
      <Route element={<Shell />}>
        <Route index element={<Backlog />} />
        <Route path="kanban" element={<Kanban />} />
        <Route path="gantt" element={<Gantt />} />
        <Route path="sessions" element={<Sessions />} />
        <Route path="dashboard" element={<Dashboard />} />
        <Route path="task/:id" element={<TaskPage />} />
        <Route path="*" element={<NotFound />} />
      </Route>
    </Routes>
  );
}

export default function App() {
  return (
    <QueryClientProvider client={client}>
      <LiveProvider>
        <BrowserRouter>
          <AppRoutes />
        </BrowserRouter>
      </LiveProvider>
    </QueryClientProvider>
  );
}
