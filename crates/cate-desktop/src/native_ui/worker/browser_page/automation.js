// Cate Browser automation, run in the page by `cate browser` page operations.
// The desktop appends one call, `return A.<operation>(<JSON arguments>)`, and
// wraps the whole in a function. Every operation returns a JSON string:
// {ok: true, ...} or {ok: false, message}. CATE_FRAME is the number of the
// frame it runs in, 0 for the page's own.
const KEY = Symbol.for("cate.automation.v1");
const A =
  globalThis[KEY] ||
  (() => {
    const ids = new WeakMap();
    const elements = new Map();
    const observations = [];
    // An id names its frame too.
    let nextId = CATE_FRAME * 1000000 + 1;
    let nextObservation = 1;
    const MAX_NODES = 6000;
    const MAX_TEXT = 512 * 1024 - 4096;
    const LANDMARKS = { NAV: "navigation", MAIN: "main", ASIDE: "complementary", DIALOG: "dialog" };
    const BUTTON_INPUTS = ["button", "submit", "reset", "image"];

    const idOf = (element) => {
      let id = ids.get(element);
      if (!id) {
        id = nextId++;
        ids.set(element, id);
      }
      elements.set(id, new WeakRef(element));
      return id;
    };
    const byId = (id) => {
      const element = elements.get(id)?.deref();
      return element && element.isConnected ? element : null;
    };
    const clean = (text, max = 200) => {
      const value = (text || "").replace(/\s+/g, " ").trim();
      return value.length > max ? value.slice(0, max - 1) + "…" : value;
    };
    const hidden = (element) => {
      if (element.hidden || element.getAttribute("aria-hidden") === "true") return true;
      const style = getComputedStyle(element);
      return style.display === "none" || style.visibility === "hidden";
    };
    const givenRole = (element) => {
      const given = (element.getAttribute("role") || "").trim().split(/\s+/)[0];
      return given && given !== "presentation" && given !== "none" ? given : null;
    };
    const role = (element) => {
      const given = givenRole(element);
      if (given) return given;
      const tag = element.tagName;
      switch (tag) {
        case "A":
        case "AREA":
          return element.hasAttribute("href") ? "link" : null;
        case "BUTTON":
        case "SUMMARY":
          return "button";
        case "INPUT": {
          const type = (element.getAttribute("type") || "text").toLowerCase();
          if (type === "hidden") return null;
          if (BUTTON_INPUTS.includes(type) || type === "file") return "button";
          if (type === "checkbox" || type === "radio") return type;
          if (type === "range") return "slider";
          if (type === "search") return "searchbox";
          if (type === "number") return "spinbutton";
          return "textbox";
        }
        case "TEXTAREA":
          return "textbox";
        case "SELECT":
          return element.multiple || element.size > 1 ? "listbox" : "combobox";
        case "OPTION":
          return "option";
        case "IMG":
          return element.getAttribute("alt") ? "img" : null;
        case "H1":
        case "H2":
        case "H3":
        case "H4":
        case "H5":
        case "H6":
          return "heading";
        case "HEADER":
          return element.closest("article, aside, main, nav, section") ? null : "banner";
        case "FOOTER":
          return element.closest("article, aside, main, nav, section") ? null : "contentinfo";
        case "FORM":
          return name(element) ? "form" : null;
        case "SECTION":
          return name(element) ? "region" : null;
        case "UL":
        case "OL":
          return "list";
        case "LI":
          return "listitem";
        case "TABLE":
          return "table";
        case "TR":
          return "row";
        case "TH":
          return "columnheader";
        case "TD":
          return "cell";
        case "IFRAME":
          return "Iframe";
        case "DIALOG":
          return "dialog";
        default:
          if (element.isContentEditable && !element.parentElement?.isContentEditable) return "textbox";
          return LANDMARKS[tag] || null;
      }
    };
    // Roles whose name is their text; their text is not listed again inside.
    const NAMED_BY_CONTENT = new Set([
      "link", "button", "heading", "option", "checkbox", "radio", "tab",
      "menuitem", "cell", "columnheader", "listitem", "treeitem",
    ]);
    const labelText = (element) => {
      const labels = element.labels ? Array.from(element.labels) : [];
      return clean(labels.map((label) => label.textContent).join(" "));
    };
    function name(element) {
      const labelledBy = element.getAttribute("aria-labelledby");
      if (labelledBy) {
        const text = labelledBy
          .split(/\s+/)
          .map((id) => document.getElementById(id)?.textContent || "")
          .join(" ");
        if (clean(text)) return clean(text);
      }
      const aria = clean(element.getAttribute("aria-label"));
      if (aria) return aria;
      const tag = element.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") {
        const type = (element.getAttribute("type") || "").toLowerCase();
        if (BUTTON_INPUTS.includes(type)) return clean(element.value || element.getAttribute("alt"));
        return (
          labelText(element) ||
          clean(element.getAttribute("placeholder")) ||
          clean(element.getAttribute("title"))
        );
      }
      if (tag === "IMG" || tag === "AREA") return clean(element.getAttribute("alt"));
      if (tag === "FIELDSET") return clean(element.querySelector("legend")?.textContent);
      if (tag === "FORM" || tag === "IFRAME") return clean(element.getAttribute("title"));
      // Whether a section has a role depends on its name, so ask no further.
      const own = tag === "SECTION" ? givenRole(element) : role(element);
      if (own && NAMED_BY_CONTENT.has(own)) {
        return clean(element.innerText ?? element.textContent) || clean(element.getAttribute("title"));
      }
      return clean(element.getAttribute("title"));
    }
    const states = (element, kind) => {
      const list = [];
      const rect = element.getBoundingClientRect();
      if (kind === "heading") list.push("level=" + (element.tagName[1] || element.getAttribute("aria-level") || "2"));
      if (element.disabled || element.getAttribute("aria-disabled") === "true") list.push("disabled");
      if (element.checked || element.getAttribute("aria-checked") === "true") list.push("checked");
      if (element.selected && kind === "option") list.push("selected");
      const expanded = element.getAttribute("aria-expanded");
      if (expanded === "true") list.push("expanded");
      if (expanded === "false") list.push("collapsed");
      const level = element.getAttribute("aria-level");
      if (kind !== "heading" && level) list.push("level=" + level);
      if (document.activeElement === element) list.push("focused");
      if (element.tagName === "INPUT" && element.type === "file") {
        list.push(element.multiple ? "file input, multiple" : "file input");
      }
      if (element.required) list.push("required");
      if (
        rect.bottom < 0 ||
        rect.right < 0 ||
        rect.top > innerHeight ||
        rect.left > innerWidth
      ) {
        list.push("offscreen");
      }
      return list;
    };
    const value = (element, kind) => {
      if (kind !== "textbox" && kind !== "searchbox" && kind !== "spinbutton" && kind !== "combobox") return "";
      if (element.tagName === "INPUT" && element.type === "password") {
        return element.value ? ' value="••••"' : "";
      }
      const text = element.tagName === "SELECT"
        ? element.selectedOptions[0]?.textContent
        : element.isContentEditable ? element.innerText : element.value;
      return clean(text) ? ' value="' + clean(text).replace(/"/g, '\\"') + '"' : "";
    };
    const quote = (text) => '"' + text.replace(/"/g, '\\"') + '"';
    const line = (element, kind) => {
      const label = name(element);
      const flags = states(element, kind);
      flags.push("id=" + idOf(element));
      return "- " + kind + (label ? " " + quote(label) : "") + value(element, kind) +
        " [" + flags.join(", ") + "]";
    };
    // Visit the shown elements under `root`: visit(element, kind, depth)
    // returns false to skip the element's children.
    const walk = (root, visit) => {
      let count = 0;
      const step = (node, depth, insideNamed) => {
        if (count >= MAX_NODES) return;
        if (node.nodeType === Node.TEXT_NODE) {
          if (!insideNamed) visit(node, "text", depth);
          return;
        }
        if (node.nodeType !== Node.ELEMENT_NODE) return;
        const element = node;
        if (["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "HEAD"].includes(element.tagName)) return;
        if (hidden(element)) return;
        count++;
        const kind = role(element);
        let childDepth = depth;
        let named = insideNamed;
        if (kind) {
          if (visit(element, kind, depth) === false) return;
          childDepth = depth + 1;
          named = named || NAMED_BY_CONTENT.has(kind);
        }
        // A label's words are already the name of its control.
        named = named || (element.tagName === "LABEL" && !!element.control && !hidden(element.control));
        if (element.tagName === "SELECT") {
          for (const option of element.options) visit(option, "option", childDepth);
          return;
        }
        for (const child of element.shadowRoot ? element.shadowRoot.childNodes : element.childNodes) {
          step(child, childDepth, named);
        }
      };
      step(root, 0, false);
      return count >= MAX_NODES;
    };
    // `frames` are the lines of the child frames, by the id of their element.
    const tree = (root, frames = []) => {
      const lines = [];
      const inside = new Map(frames.map((frame) => [frame.owner, frame.lines]));
      const truncated = walk(root, (node, kind, depth) => {
        const indent = "  ".repeat(depth);
        if (kind === "text") {
          const text = clean(node.textContent);
          if (text) lines.push(indent + "- text " + quote(text));
          return;
        }
        lines.push(indent + line(node, kind));
        for (const inner of inside.get(ids.get(node)) || []) lines.push(indent + "  " + inner);
      });
      if (truncated) lines.push("(the page has more elements than a snapshot lists)");
      return lines;
    };
    const matches = (locator) => {
      const wantedRole = locator.role?.toLowerCase();
      const wantedName = locator.exact ? locator.name : locator.name?.toLowerCase();
      const found = [];
      walk(document.documentElement, (node, kind) => {
        if (kind === "text") return;
        if (wantedRole && kind.toLowerCase() !== wantedRole) return;
        if (locator.name != null) {
          const label = name(node);
          if (locator.exact ? label !== wantedName : !label.toLowerCase().includes(wantedName)) return;
        }
        found.push([node, kind]);
      });
      return found;
    };
    const describe = (locator) =>
      [locator.role && "role " + locator.role, locator.name != null && "name " + quote(locator.name)]
        .filter(Boolean)
        .join(" and ");
    const resolve = (target) => {
      if (target.kind === "point") {
        const element = document.elementFromPoint(target.at.x, target.at.y);
        return element ? { element } : { message: "no element is at " + target.at.x + "," + target.at.y };
      }
      if (target.kind === "element") {
        const element = byId(target.id);
        return element
          ? { element }
          : { message: "element " + target.id + " is not in the page; take a new snapshot" };
      }
      const found = matches(target.locator);
      if (found.length === 1) return { element: found[0][0] };
      if (!found.length) return { message: "no element matches " + describe(target.locator), retry: true };
      return {
        message: found.length + " elements match " + describe(target.locator) +
          "; pick an id or narrow with --role or --exact:\n" +
          found.slice(0, 10).map(([node, kind]) => line(node, kind)).join("\n"),
      };
    };
    const ok = (fields) => JSON.stringify({ ok: true, ...fields });
    const fail = (message, retry = false) => JSON.stringify({ ok: false, message, retry });
    const viewport = () => {
      const page = document.documentElement;
      const below = Math.max(0, page.scrollHeight - scrollY - innerHeight);
      return "Viewport " + innerWidth + "x" + innerHeight + " at " + Math.round(scrollX) + "," +
        Math.round(scrollY) + " of a " + page.scrollWidth + "x" + page.scrollHeight + " page" +
        (below ? " (" + Math.round(below) + "px below)" : "");
    };
    // The changed lines, removals first, each under the lines that locate it.
    const marked = (lines, changed, mark) => {
      const found = [];
      const above = [];
      for (const line of lines) {
        const depth = (line.length - line.trimStart().length) / 2;
        above.length = Math.min(above.length, depth);
        if (changed(line)) {
          for (const ancestor of above) {
            if (ancestor && !ancestor.printed) found.push("  " + ancestor.line);
            if (ancestor) ancestor.printed = true;
          }
          found.push(mark + " " + line);
        }
        above[depth] = { line, printed: changed(line) };
      }
      return found;
    };
    const diff = (before, after) => {
      const old = new Set(before);
      const current = new Set(after);
      return marked(before, (line) => !current.has(line), "-")
        .concat(marked(after, (line) => !old.has(line), "+"));
    };
    const visible = (element) => {
      if (!element.isConnected || hidden(element)) return false;
      const rect = element.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0;
    };
    const describeElement = (element) => {
      const tag = element.tagName.toLowerCase();
      const id = element.id ? "#" + element.id : "";
      const text = clean(element.innerText ?? element.textContent, 60);
      return "<" + tag + id + ">" + (text ? " " + quote(text) : "");
    };

    return {
      // The content box of a frame's element, in this document's viewport.
      frameOwner(element) {
        const rect = element.getBoundingClientRect();
        const style = getComputedStyle(element);
        const x = rect.left + element.clientLeft + parseFloat(style.paddingLeft);
        const y = rect.top + element.clientTop + parseFloat(style.paddingTop);
        return { id: idOf(element), x, y, shown: visible(element) };
      },
      // Whether the element of this id is what a click at x,y reaches.
      reaches({ id, x, y }) {
        const element = byId(id);
        if (!element) return fail("the frame left the page", true);
        const top = document.elementFromPoint(x, y);
        if (top && top !== element) {
          return fail("the frame is covered by " + describeElement(top) +
            "; close or dismiss it (a dialog, banner or menu), then retry", true);
        }
        return ok({ width: innerWidth });
      },
      frameLines({ element, frames }) {
        const root = element == null ? document.body || document.documentElement : byId(element);
        if (!root) return fail("element " + element + " is not in the page; take a new snapshot");
        return ok({ lines: tree(root, frames) });
      },
      matching({ locator }) {
        return ok({ lines: matches(locator).map(([node, kind]) => line(node, kind)) });
      },
      // `remember` keeps the tree if none is kept; `after` an action prints
      // the changes since the last one kept, or with "all" the whole tree.
      snapshot({ element, baseline, frames, remember, after }) {
        if (remember && observations.length) return ok({});
        let root = document.documentElement;
        if (element != null) {
          root = byId(element);
          if (!root) return fail("element " + element + " is not in the page; take a new snapshot");
        }
        const lines = tree(root, frames);
        const last = observations[observations.length - 1];
        const id = "o" + (CATE_FRAME ? CATE_FRAME + "-" : "") + nextObservation++;
        // A part of the page is no baseline for the whole.
        if (element == null) {
          observations.push([id, lines]);
          if (observations.length > 8) observations.shift();
        }
        if (remember) return ok({});
        let text = "Observation " + id + "\nPage " + quote(clean(document.title)) + " " + location.href +
          "\n" + viewport() + "\n";
        if (after === "changes" && last) {
          text += "Changes since the last observation:\n" + (diff(last[1], lines).join("\n") || "No changes.");
        } else {
          text += lines.join("\n");
        }
        if (baseline != null) {
          const before = observations.find(([known]) => known === baseline);
          if (!before) return fail("observation " + baseline + " is unknown or expired");
          const changes = diff(before[1], lines);
          text += "\n\nChanges since " + baseline + ":\n" + (changes.join("\n") || "(none)");
        }
        if (text.length > MAX_TEXT) text = text.slice(0, MAX_TEXT) + "\n(truncated; snapshot an element id)";
        return ok({ text });
      },
      find({ locator }) {
        const found = matches(locator);
        if (!found.length) return ok({ text: "No element matches " + describe(locator) + "." });
        return ok({ text: found.map(([node, kind]) => line(node, kind)).join("\n") });
      },
      // The element's center in viewport CSS pixels, scrolled into view.
      locate({ target, choose }) {
        const { element, message, retry } = resolve(target);
        if (!element) return fail(message, retry);
        const select = choose && element.tagName === "OPTION" && element.closest("select");
        if (select) {
          if (element.disabled || select.disabled) return fail("element " + idOf(element) + " is disabled", true);
          if (!element.selected) {
            element.selected = true;
            select.dispatchEvent(new Event("input", { bubbles: true }));
            select.dispatchEvent(new Event("change", { bubbles: true }));
          }
          return ok({ chosen: true });
        }
        if (element.disabled || element.getAttribute("aria-disabled") === "true") {
          return fail("element " + idOf(element) + " is disabled", true);
        }
        element.scrollIntoView({ block: "center", inline: "center" });
        if (!visible(element)) return fail("element " + idOf(element) + " is not visible", true);
        const rect = element.getBoundingClientRect();
        const x = rect.left + rect.width / 2;
        const y = rect.top + rect.height / 2;
        const top = document.elementFromPoint(x, y);
        if (top && top !== element && !element.contains(top) && !top.contains(element)) {
          return fail("element " + idOf(element) + " is covered by " + describeElement(top) +
            "; close or dismiss it (a dialog, banner or menu), then retry", true);
        }
        return ok({ x, y, width: innerWidth });
      },
      // Focus a field and select its whole text so typing replaces it.
      focusField({ target }) {
        const { element, message, retry } = resolve(target);
        if (!element) return fail(message, retry);
        const field = element.tagName === "LABEL" && element.control ? element.control : element;
        const editable = field.isContentEditable ||
          (field.tagName === "TEXTAREA") ||
          (field.tagName === "INPUT" && !["checkbox", "radio", "file", ...BUTTON_INPUTS].includes(field.type));
        if (!editable) return fail("element " + idOf(field) + " is not a text field");
        if (field.disabled || field.readOnly) return fail("element " + idOf(field) + " is not editable", true);
        field.scrollIntoView({ block: "center", inline: "center" });
        field.focus();
        if (field.isContentEditable) {
          const range = document.createRange();
          range.selectNodeContents(field);
          const selection = getSelection();
          selection.removeAllRanges();
          selection.addRange(range);
        } else {
          field.select();
        }
        return ok({ empty: field.isContentEditable ? !field.textContent : !field.value });
      },
      attribute({ target, name: attribute }) {
        const { element, message } = resolve(target);
        if (!element) return fail(message);
        if (attribute === "value" && "value" in element) {
          const secret = element.tagName === "INPUT" && element.type === "password";
          return ok({ text: secret && element.value ? "••••" : String(element.value) });
        }
        const found = element.getAttribute(attribute);
        if (found == null) return fail("element " + idOf(element) + " has no " + attribute + " attribute");
        return ok({ text: found });
      },
      check({ condition }) {
        if (condition.kind === "url") {
          const parts = condition.pattern.split(/\*+/).map((part) => part.replace(/[.+?^${}()|[\]\\]/g, "\\$&"));
          return new RegExp("^" + parts.join(".*") + "$").test(location.href)
            ? ok({})
            : fail("the address is " + quote(location.href));
        }
        if (condition.kind === "text") {
          const body = document.body;
          const shown = (body ? body.innerText ?? body.textContent : "").includes(condition.text);
          return shown ? ok({}) : fail("the page does not show " + quote(condition.text));
        }
        const { element, message } = resolve(condition.target);
        const state = condition.state;
        if (!element) return state === "hidden" && !message.includes("elements match") ? ok({}) : fail(message);
        const disabled = element.disabled || element.getAttribute("aria-disabled") === "true";
        const checked = element.checked || element.getAttribute("aria-checked") === "true";
        const reached = {
          visible: visible(element),
          hidden: !visible(element),
          enabled: !disabled,
          disabled,
          checked,
          unchecked: !checked,
        }[state];
        return reached ? ok({}) : fail("element " + idOf(element) + " is not " + state);
      },
      // "checked" or "unchecked" for a checkbox, radio or switch.
      toggleState({ target }) {
        const { element, message, retry } = resolve(target);
        if (!element) return fail(message, retry);
        const control = element.tagName === "LABEL" && element.control ? element.control : element;
        const native = control.tagName === "INPUT" && ["checkbox", "radio"].includes(control.type);
        const role = control.getAttribute("role");
        if (!native && !["checkbox", "radio", "switch", "menuitemcheckbox", "menuitemradio"].includes(role)) {
          return fail("element " + idOf(control) + " is not a checkbox or radio");
        }
        const checked = native ? control.checked : control.getAttribute("aria-checked") === "true";
        return ok({ text: checked ? "checked" : "unchecked" });
      },
      selectOption({ target, values }) {
        const { element, message, retry } = resolve(target);
        if (!element) return fail(message, retry);
        const select = element.tagName === "LABEL" && element.control ? element.control : element;
        if (select.tagName !== "SELECT") {
          return fail("element " + idOf(select) + " is not a select; click one of its options by id");
        }
        if (select.disabled) return fail("element " + idOf(select) + " is disabled", true);
        if (values.length > 1 && !select.multiple) return fail("element " + idOf(select) + " takes one option");
        const options = Array.from(select.options).filter((option) => !option.disabled);
        const chosen = [];
        for (const wanted of values) {
          const byValue = options.filter((option) => option.value === wanted);
          const byLabel = options.filter((option) => clean(option.label || option.text) === wanted.trim());
          const found = byValue.length === 1 ? byValue : byLabel;
          if (!found.length) {
            return fail("No enabled option has the label or value " + quote(wanted) +
              ". A snapshot lists a select's options under it.");
          }
          if (found.length > 1) {
            return fail("Several options have the label " + quote(wanted) + ". Pass the option's value.");
          }
          chosen.push(found[0]);
        }
        for (const option of select.options) option.selected = chosen.includes(option);
        select.dispatchEvent(new Event("input", { bubbles: true }));
        select.dispatchEvent(new Event("change", { bubbles: true }));
        return ok({});
      },
      // "input" when the target is (or labels) a file input, else "opener".
      fileTarget({ target }) {
        if (target == null) {
          const inputs = Array.from(document.querySelectorAll("input[type=file]")).filter((input) => !input.disabled);
          if (inputs.length !== 1) {
            return fail(inputs.length
              ? inputs.length + " file inputs are on the page; give the one to use"
              : "the page has no file input; give the button that opens the file chooser");
          }
          return ok({ text: "input", x: null, id: idOf(inputs[0]) });
        }
        const { element, message, retry } = resolve(target);
        if (!element) return fail(message, retry);
        const control = element.tagName === "LABEL" && element.control ? element.control : element;
        const input = control.tagName === "INPUT" && control.type === "file";
        return ok({ text: input ? "input" : "opener", id: idOf(control) });
      },
      selectText({ target, text, prefix, suffix, cursor }) {
        const { element, message } = resolve(target);
        if (!element) return fail(message);
        const before = prefix || "";
        const needle = before + text + (suffix || "");
        const field = element.tagName === "INPUT" || element.tagName === "TEXTAREA";
        const content = field ? element.value : element.textContent;
        const first = content.indexOf(needle);
        if (first < 0) return fail("element " + idOf(element) + " does not contain " + quote(needle));
        if (content.indexOf(needle, first + 1) >= 0) {
          return fail(quote(needle) + " occurs more than once; add --prefix or --suffix");
        }
        let start = first + before.length;
        let end = start + text.length;
        if (cursor === "before") end = start;
        if (cursor === "after") start = end;
        element.scrollIntoView({ block: "center", inline: "center" });
        if (field) {
          element.focus();
          element.setSelectionRange(start, end);
          return ok({});
        }
        const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
        const range = document.createRange();
        let offset = 0;
        let started = false;
        for (let node = walker.nextNode(); node; node = walker.nextNode()) {
          const length = node.textContent.length;
          if (!started && start <= offset + length) {
            range.setStart(node, start - offset);
            started = true;
          }
          if (started && end <= offset + length) {
            range.setEnd(node, end - offset);
            break;
          }
          offset += length;
        }
        const selection = getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
        return ok({});
      },
    };
  })();
globalThis[KEY] = A;
