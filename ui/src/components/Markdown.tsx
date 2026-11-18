import { createContext, createElement, useContext, useState, type ReactNode } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { TaskLink } from "@/components/TaskLink";
import type { Attachment } from "@/lib/api";
import { formatBytes } from "@/lib/format";
import { cn } from "@/lib/utils";

/**
 * Task text comes from agents and is untrusted. What makes this safe:
 * - raw HTML in the text is dropped (`skipHtml`; there is no rehype-raw), nothing is ever put in
 *   with innerHTML;
 * - only these URLs survive: http(s), mailto and a link to another task (`/task/T-5`); anything
 *   else (javascript:, data:, file:, relative paths) is removed and the link text stays;
 * - images are never loaded: an image becomes its alt text as a link;
 * - links to other sites open in a new tab with rel="noopener noreferrer".
 */
const ALLOWED_URL = /^(https?:\/\/|mailto:|\/task\/T-\d+$|attachment:)/i;

function safeUrl(url: string): string {
  const trimmed = url.trim();
  return ALLOWED_URL.test(trimmed) ? trimmed : "";
}

/**
 * `attachment:name.png` points at a file of the item the text belongs to. It is resolved here, by
 * name, against the attachments of THAT item only (`Markdown` gets them as a prop; text that is not
 * the item's own, such as a search excerpt, gets none and shows just the alt text). What reaches the
 * page is built from the attachment's number (`/ui/files/<id>`), never from the text.
 */
const AttachmentsContext = createContext<Attachment[] | null>(null);

const ATTACHMENT_PREFIX = "attachment:";

function attachmentNamed(list: Attachment[] | null, href: string): Attachment | null | undefined {
  if (list === null) return undefined; // not the markdown of an item: not understood
  let name: string;
  try {
    name = decodeURIComponent(href.slice(ATTACHMENT_PREFIX.length));
  } catch {
    return null;
  }
  return list.find((a) => a.name === name) ?? null;
}

const NOT_FOUND = <small className="ml-1 text-xs text-muted-foreground">attachment not found</small>;

function AttachmentImage({ href, alt }: { href: string; alt: string }) {
  const list = useContext(AttachmentsContext);
  const [broken, setBroken] = useState(false);
  const text = alt.trim();
  const found = attachmentNamed(list, href);
  if (found === undefined) return <span>{text}</span>;
  if (found === null) {
    return (
      <span>
        {text}
        {NOT_FOUND}
      </span>
    );
  }
  const address = `/ui/files/${found.id}`;
  if (found.kind !== "image") {
    return (
      <a href={address} download={found.name} className={LINK}>
        {text || found.name}
        <span className="ml-1 text-xs text-muted-foreground">{`(${found.name}, ${formatBytes(found.size)})`}</span>
      </a>
    );
  }
  if (broken) return <span>{text || found.name}</span>;
  return (
    <a href={address} target="_blank" rel="noopener noreferrer" className="inline-block max-w-full rounded-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
      <img
        src={address}
        alt={text || found.name}
        loading="lazy"
        onError={() => setBroken(true)}
        className="h-auto max-w-full rounded-md border"
      />
    </a>
  );
}

function AttachmentLink({ href, children }: { href: string; children?: ReactNode }) {
  const list = useContext(AttachmentsContext);
  const found = attachmentNamed(list, href);
  if (found === undefined) return <span>{children}</span>;
  if (found === null) {
    return (
      <span>
        {children}
        {NOT_FOUND}
      </span>
    );
  }
  const address = `/ui/files/${found.id}`;
  return found.kind === "image" ? (
    <a href={address} target="_blank" rel="noopener noreferrer" className={LINK}>
      {children}
    </a>
  ) : (
    <a href={address} download={found.name} className={LINK}>
      {children}
    </a>
  );
}

const LINK = "text-primary underline underline-offset-2 break-all hover:no-underline";

type MdNode = { type: string; depth?: number; children?: MdNode[] };

/**
 * Headings in the text start at h3 whatever level the author used (the page has the title as h1
 * and a section as h2, so the first heading of the text cannot skip a level), and keep the steps
 * between each other: a text that only has `##` and `####` gets h3 and h5.
 * Code blocks are not headings, so a `#` inside one does not count.
 */
function shiftHeadings() {
  return (tree: MdNode) => {
    const headings: MdNode[] = [];
    const walk = (node: MdNode) => {
      if (node.type === "heading" && node.depth) headings.push(node);
      node.children?.forEach(walk);
    };
    walk(tree);
    if (headings.length === 0) return;
    const shallowest = Math.min(...headings.map((h) => h.depth ?? 1));
    for (const h of headings) h.depth = (h.depth ?? 1) - shallowest + 1;
  };
}

function heading(level: number, className: string) {
  const tag = `h${Math.min(level + 2, 6)}`;
  return function Heading({ children }: { children?: ReactNode }) {
    return createElement(tag, { className }, children);
  };
}

const components: Components = {
  h1: heading(1, "mt-2 text-base font-semibold"),
  h2: heading(2, "mt-2 text-sm font-semibold"),
  h3: heading(3, "mt-2 text-sm font-semibold"),
  h4: heading(4, "mt-2 text-sm font-medium"),
  h5: heading(5, "mt-2 text-sm font-medium"),
  h6: heading(6, "mt-2 text-sm font-medium text-muted-foreground"),
  p: ({ children }) => <p className="leading-relaxed">{children}</p>,
  ul: ({ children }) => <ul className="list-disc space-y-1 pl-5">{children}</ul>,
  ol: ({ children }) => <ol className="list-decimal space-y-1 pl-5">{children}</ol>,
  li: ({ children }) => <li className="[&>input]:mr-2">{children}</li>,
  blockquote: ({ children }) => <blockquote className="border-l-2 pl-3 text-muted-foreground">{children}</blockquote>,
  hr: () => <hr className="my-2" />,
  a: ({ href, children }) => {
    if (!href) return <span>{children}</span>;
    if (href.toLowerCase().startsWith(ATTACHMENT_PREFIX)) return <AttachmentLink href={href}>{children}</AttachmentLink>;
    const task = /^\/task\/(T-\d+)$/.exec(href);
    if (task) {
      return (
        <TaskLink id={task[1]} className={LINK}>
          {children}
        </TaskLink>
      );
    }
    return (
      <a href={href} target="_blank" rel="noopener noreferrer" className={LINK}>
        {children}
      </a>
    );
  },
  // Never an <img>: it would make the browser fetch from whatever host the agent wrote.
  img: ({ src, alt }) => {
    // a file of this item, shown from the server (see AttachmentsContext); anything else stays as before
    if (src?.toLowerCase().startsWith(ATTACHMENT_PREFIX)) return <AttachmentImage href={src} alt={alt ?? ""} />;
    const text = alt?.trim();
    if (!src || !/^https?:\/\//i.test(src)) return <span>{text}</span>;
    return (
      <a href={src} target="_blank" rel="noopener noreferrer" className={LINK} title="Images are not loaded; open it in a new tab">
        {text || "image"}
      </a>
    );
  },
  pre: ({ children }) => (
    // focusable, so that a keyboard user can scroll a code block that is wider than the page
    <pre tabIndex={0} className="overflow-x-auto rounded-md border bg-muted p-3 font-mono text-xs leading-relaxed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring [&_code]:bg-transparent [&_code]:p-0">{children}</pre>
  ),
  code: ({ children, className }) => <code className={cn("rounded bg-muted px-1 py-0.5 font-mono text-[0.85em]", className)}>{children}</code>,
  table: ({ children }) => (
    <div tabIndex={0} className="overflow-x-auto rounded-md border focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
      <table className="w-full border-collapse text-left text-sm">{children}</table>
    </div>
  ),
  // the last row has no line under it: the table's own border closes it
  tr: ({ children }) => <tr className="[&:last-child>td]:border-b-0">{children}</tr>,
  th: ({ children, style }) => (
    <th style={style} className="border-b bg-muted/50 px-3 py-1.5 font-medium">
      {children}
    </th>
  ),
  td: ({ children, style }) => (
    <td style={style} className="border-b px-3 py-1.5">
      {children}
    </td>
  ),
};

/** `attachments`: the files of the item this text belongs to, so `attachment:name.png` can be resolved; leave it out for any other text. */
export function Markdown({ children, attachments }: { children: string; attachments?: Attachment[] }) {
  if (!children.trim()) return null;
  return (
    <AttachmentsContext.Provider value={attachments ?? null}>
      <div className="space-y-3 break-words text-sm">
        <ReactMarkdown remarkPlugins={[remarkGfm, shiftHeadings]} components={components} skipHtml urlTransform={safeUrl}>
          {children}
        </ReactMarkdown>
      </div>
    </AttachmentsContext.Provider>
  );
}
