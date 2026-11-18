// A stand-in for the browser's EventSource, so a test can play the server's side of /ui/events.
type Listener = (e: MessageEvent) => void;

export class FakeEventSource {
  static instances: FakeEventSource[] = [];
  static reset() {
    FakeEventSource.instances = [];
  }
  static get last(): FakeEventSource {
    return FakeEventSource.instances[FakeEventSource.instances.length - 1];
  }

  url: string;
  readyState = 0; // CONNECTING
  closed = false;
  onopen: ((e: Event) => void) | null = null;
  onerror: ((e: Event) => void) | null = null;
  private listeners: Record<string, Listener[]> = {};

  constructor(url: string) {
    this.url = url;
    FakeEventSource.instances.push(this);
  }
  addEventListener(type: string, fn: Listener) {
    (this.listeners[type] ??= []).push(fn);
  }
  removeEventListener(type: string, fn: Listener) {
    this.listeners[type] = (this.listeners[type] ?? []).filter((f) => f !== fn);
  }
  close() {
    this.closed = true;
    this.readyState = 2;
  }

  /** The connection is established. */
  open() {
    this.readyState = 1;
    this.onopen?.(new Event("open"));
  }
  /** The server sends an event. */
  emit(type: string, data: string) {
    for (const fn of this.listeners[type] ?? []) fn(new MessageEvent(type, { data }));
  }
  /** The connection broke; the browser will reconnect by itself. */
  drop() {
    this.readyState = 0;
    this.onerror?.(new Event("error"));
  }
}
