// Commande de réponse d'un formulaire (J19), fournie par `App.svelte` aux
// encarts de la conversation : réelle (`answer_form` du cœur) ou simulée.

import { getContext, setContext } from "svelte";
import type { FormReply } from "./model";

export type FormsApi = {
  /** Envoie une réponse ; le message fabriqué arrive par `form_message`. */
  answer(formId: string, answer: FormReply): Promise<void>;
};

const KEY = Symbol("orchestrator.forms");

export function setFormsApi(api: FormsApi): void {
  setContext(KEY, api);
}

/** API des formulaires ; sans `App` (tests de composant), toute réponse échoue. */
export function getFormsApi(): FormsApi {
  return (
    getContext<FormsApi | undefined>(KEY) ?? {
      answer: () => Promise.reject(new Error("formulaires indisponibles")),
    }
  );
}
