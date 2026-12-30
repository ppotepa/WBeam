import { Show, createUniqueId, type JSX } from "solid-js";
import ChevronRight from "lucide-solid/icons/chevron-right";

// A button, not <summary>: WebKit gives that no role a screen reader knows, and
// draws its triangle with a letter that not every system has.
export function Disclosure(props: {
  readonly class: string;
  readonly open: boolean;
  readonly onToggle: (open: boolean) => void;
  readonly label: JSX.Element;
  // Words at the end of the line, in place of the triangle before it.
  readonly words?: readonly [show: string, hide: string];
  readonly children: JSX.Element;
}) {
  const body = createUniqueId();
  return (
    <div class={`disclosure ${props.class}`} classList={{ open: props.open }}>
      <button
        type="button" class="disclosure-head" aria-expanded={props.open} aria-controls={body}
        onClick={() => props.onToggle(!props.open)}
      >
        <Show when={!props.words}><ChevronRight size={18} class="chevron" /></Show>
        {props.label}
        <Show when={props.words}>
          {(words) => <span class="disclosure-word" aria-hidden="true">{words()[props.open ? 1 : 0]}</span>}
        </Show>
      </button>
      <div id={body} hidden={!props.open}>{props.children}</div>
    </div>
  );
}
