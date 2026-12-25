// Entry of the module's browser code: the frame imports modules/invoicing/invoicing.js.
import { EditorElement } from "./editor.ts";
import { FormElement } from "./form.ts";
import { StateElement } from "./state.ts";
import { WaitingElement } from "./waiting.ts";

customElements.define("invoicing-editor", EditorElement);
customElements.define("invoicing-form", FormElement);
customElements.define("invoicing-state", StateElement);
customElements.define("invoicing-waiting", WaitingElement);
