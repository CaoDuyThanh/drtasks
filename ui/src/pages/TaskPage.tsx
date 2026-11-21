import { Link, useParams } from "react-router-dom";
import { TaskDetail } from "@/components/TaskDetail";

/** `/task/:id`: one item in full. */
export function TaskPage() {
  const { id = "" } = useParams();
  return (
    <main className="container max-w-4xl space-y-4 py-6">
      <Link to="/backlog" className="inline-block rounded-sm text-sm text-muted-foreground underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
        ← Backlog
      </Link>
      <TaskDetail id={id} />
    </main>
  );
}
