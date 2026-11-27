// Commandes d'un formulaire (J19), fournies par `App.svelte` aux encarts de
// la conversation : réelles (`form_answer`, `form_resend` du cœur) ou simulées.

import { getContext, setContext } from "svelte";
import type { FormAnswer } from "../core/bindings/FormAnswer";

export type FormsApi = {
  /** Envoie une réponse ; le message fabriqué arrive par `form_message`. */
  answer(formId: string, answer: FormAnswer): Promise<void>;
  /** Formulaire interrompu (`form_restored`) : ses réponses repartent au fil principal. */
  resend(formId: string): Promise<void>;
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
      resend: () => Promise.reject(new Error("formulaires indisponibles")),
    }
  );
}
