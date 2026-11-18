import { Link } from "react-router-dom";

export function NotFound() {
  return (
    <main className="container space-y-3 py-6">
      <h1 className="text-xl font-semibold tracking-tight">Page not found</h1>
      <Link to="/" className="underline underline-offset-2">
        Back to the backlog
      </Link>
    </main>
  );
}
