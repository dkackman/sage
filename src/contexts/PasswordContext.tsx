import { commands } from '@/bindings';
import { PasswordDialog } from '@/components/dialogs/PasswordDialog';
import { useBiometric } from '@/hooks/useBiometric';
import { createContext, ReactNode, useCallback, useRef, useState } from 'react';
import { useWallet } from './WalletContext';

/** What a protected operation needs to go ahead: the key's password, or null if it has none. */
export interface Authorization {
  password: string | null;
}

export interface PasswordContextType {
  /**
   * Asks the user for the password of a key, by default the active wallet's. A key without a
   * password falls back to the biometric prompt, if that's enabled. Resolves to null if the user
   * cancels, in which case the operation shouldn't go ahead.
   */
  authenticate: (fingerprint?: number) => Promise<Authorization | null>;
}

export const PasswordContext = createContext<PasswordContextType | undefined>(
  undefined,
);

export function PasswordProvider({ children }: { children: ReactNode }) {
  const { wallet } = useWallet();
  const { promptIfEnabled } = useBiometric();
  const [open, setOpen] = useState(false);
  const pending = useRef<((password: string | null) => void) | null>(null);

  const askForPassword = useCallback(
    () =>
      new Promise<string | null>((resolve) => {
        // A newer request replaces one that's still open.
        pending.current?.(null);
        pending.current = resolve;
        setOpen(true);
      }),
    [],
  );

  const authenticate = useCallback(
    async (fingerprint?: number): Promise<Authorization | null> => {
      const target = fingerprint ?? wallet?.fingerprint;
      const key =
        target === undefined
          ? null
          : (await commands.getKey({ fingerprint: target })).key;

      // A password and the biometric prompt are never both asked for.
      if (key?.has_password) {
        const password = await askForPassword();
        return password === null ? null : { password };
      }

      return (await promptIfEnabled()) ? { password: null } : null;
    },
    [wallet?.fingerprint, askForPassword, promptIfEnabled],
  );

  const settle = useCallback((password: string | null) => {
    setOpen(false);
    pending.current?.(password);
    pending.current = null;
  }, []);

  return (
    <PasswordContext.Provider value={{ authenticate }}>
      {children}
      <PasswordDialog
        open={open}
        onSubmit={settle}
        onCancel={() => settle(null)}
      />
    </PasswordContext.Provider>
  );
}
