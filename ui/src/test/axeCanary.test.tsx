import { render } from "@testing-library/react";
import axe from "axe-core";
import { expect, it } from "vitest";

// If axe-core did not really run in this environment, the accessibility tests would pass for the
// wrong reason. This page has two known violations and must be reported.
it("axe-core finds a button without a name and an image without alt text", async () => {
  const { container } = render(
    <main>
      <h1>t</h1>
      <button />
      <img src="x.png" />
    </main>,
  );
  const results = await axe.run(container, { rules: { "color-contrast": { enabled: false } } });
  const ids = results.violations.map((v) => v.id);
  expect(ids).toContain("button-name");
  expect(ids).toContain("image-alt");
});
