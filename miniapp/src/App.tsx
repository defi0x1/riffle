import { useEffect, useMemo, useState } from "react";
import type { Keypair } from "@solana/web3.js";

import { ApiClient } from "./api/client";
import { TX_STATUS_MESSAGE, pollUntilSettled } from "./api/txStatus";
import type { BuildTxResponse, SubmitTxResponse, TxStatus } from "./api/types";
import { CreateWallet } from "./components/CreateWallet";
import { Dashboard } from "./components/Dashboard";
import { ExportKey } from "./components/ExportKey";
import { ImportWallet } from "./components/ImportWallet";
import { TxReview } from "./components/TxReview";
import { WalletProvider, useWallet } from "./state/WalletContext";

type View = "dashboard" | "export";

const TX_STATUS_CLASS: Record<TxStatus, string> = {
  submitted: "warning-text",
  confirmed: "verify-ok",
  failed: "error-text",
  expired: "error-text",
};

interface PendingTx {
  response: BuildTxResponse;
  ephemeralPositionKeypair?: Keypair;
}

function AppInner(): JSX.Element {
  const { vault, loading, error, forgetWallet } = useWallet();
  const [onboardingMode, setOnboardingMode] = useState<"create" | "import" | null>(null);
  const [view, setView] = useState<View>("dashboard");
  const [pendingTx, setPendingTx] = useState<PendingTx | null>(null);
  const [lastTx, setLastTx] = useState<SubmitTxResponse | null>(null);
  const [registerError, setRegisterError] = useState<string | null>(null);

  const apiClient = useMemo(() => new ApiClient({ baseUrl: import.meta.env.VITE_API_BASE_URL }), []);

  // The backend acts only for a registered wallet, so register as soon as one is available.
  const publicKey = vault?.publicKey;
  useEffect(() => {
    if (!publicKey) return;
    setRegisterError(null);
    apiClient.registerWallet({ pubkey: publicKey }).catch((err: unknown) => {
      setRegisterError(err instanceof Error ? err.message : "wallet registration failed");
    });
  }, [apiClient, publicKey]);

  if (loading) {
    return <div className="screen">Loading...</div>;
  }

  if (error) {
    return (
      <div className="screen">
        <h1>Storage unavailable</h1>
        <p className="error-text">{error}</p>
        <p>
          This app stores your encrypted wallet in this browser's local storage. If that storage
          is disabled (private browsing, a restrictive browser setting), the wallet cannot be
          read here.
        </p>
      </div>
    );
  }

  if (!vault) {
    if (onboardingMode === "create") return <CreateWallet />;
    if (onboardingMode === "import") return <ImportWallet />;
    return (
      <div className="screen">
        <h1>No wallet found on this device</h1>
        <p>
          Either this is the first time opening the app here, or this device's local storage was
          cleared. If a wallet was created before and the recovery phrase was backed up, import it
          below.
        </p>
        <button onClick={() => setOnboardingMode("create")}>Create a new wallet</button>
        <button onClick={() => setOnboardingMode("import")}>Import an existing wallet</button>
      </div>
    );
  }

  if (pendingTx) {
    return (
      <TxReview
        vault={vault}
        apiClient={apiClient}
        buildResponse={pendingTx.response}
        {...(pendingTx.ephemeralPositionKeypair
          ? { ephemeralPositionKeypair: pendingTx.ephemeralPositionKeypair }
          : {})}
        onSigned={(result) => {
          setLastTx(result);
          setPendingTx(null);
          void pollUntilSettled(result, (s) => apiClient.getTransactionStatus(s)).then((status) =>
            // A newer transaction may have replaced this one while it was being polled.
            setLastTx((tx) => (tx?.signature === result.signature ? { ...tx, status } : tx)),
          );
        }}
        onCancel={() => setPendingTx(null)}
      />
    );
  }

  if (view === "export") {
    return (
      <div className="screen">
        <ExportKey />
        <button onClick={() => setView("dashboard")}>Back</button>
      </div>
    );
  }

  return (
    <div>
      {registerError && <p className="error-text">Wallet not registered: {registerError}</p>}
      {lastTx && (
        <p className={TX_STATUS_CLASS[lastTx.status]}>
          {TX_STATUS_MESSAGE[lastTx.status]}: {lastTx.signature}
        </p>
      )}
      <Dashboard
        publicKey={vault.publicKey}
        apiClient={apiClient}
        onBuildResult={(response, ephemeralPositionKeypair) =>
          setPendingTx(
            ephemeralPositionKeypair ? { response, ephemeralPositionKeypair } : { response },
          )
        }
        onExport={() => setView("export")}
        onForget={() => void forgetWallet()}
      />
    </div>
  );
}

export function App(): JSX.Element {
  return (
    <WalletProvider>
      <AppInner />
    </WalletProvider>
  );
}
