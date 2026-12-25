// Entry of the module's browser code: the frame imports modules/invoicing/invoicing.js.
import { FormElement } from "./form.ts";
import { StateElement } from "./state.ts";

customElements.define("invoicing-form", FormElement);
customElements.define("invoicing-state", StateElement);
