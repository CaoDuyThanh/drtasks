import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render } from "@testing-library/react";
import type { ReactElement } from "react";
import { MemoryRouter, useLocation } from "react-router-dom";
import { LiveProvider } from "@/lib/live";

/** Shows the router's current location, so a test can read the URL the page wrote. */
export function Location() {
  const { pathname, search } = useLocation();
  return <output data-testid="location">{pathname + search}</output>;
}

export function renderWithApp(ui: ReactElement, url = "/") {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <LiveProvider>
        <MemoryRouter initialEntries={[url]}>
          {ui}
          <Location />
        </MemoryRouter>
      </LiveProvider>
    </QueryClientProvider>,
  );
}
