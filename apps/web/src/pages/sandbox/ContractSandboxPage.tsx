import React, { useState } from "react";
import SnippetGenerator, { safeStringify } from "../../components/sandbox/SnippetGenerator";
import TestnetFaucetBar from "../../components/sandbox/TestnetFaucetBar";

interface ImportMetaEnv {
  readonly VITE_STELLAR_NETWORK?: string;
}

interface ImportMeta {
  readonly env?: ImportMetaEnv;
}

const NETWORK = import.meta.env?.VITE_STELLAR_NETWORK ?? "testnet";

type SandboxArgValue = string | number | bigint | boolean | null | undefined;

interface MethodConfig {
  name: string;
  type: "read" | "write";
  sampleArgs: Record<string, SandboxArgValue>;
  description: string;
}

const CONTRACT_DEFINITIONS: Record<string, { description: string; methods: MethodConfig[] }> = {
  Payment: {
    description: "SEP-41 payment routing, split payouts, and automated escrow forwarding",
    methods: [
      {
        name: "get_balance",
        type: "read",
        sampleArgs: {
          account: "GBRPYHIL2CI3FNQ4BXLFMNDLFJUNPU2HY3ZMFSHONUCEOASW7QC7OX2H",
          token: "CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC",
        },
        description: "Query token balance and available payment allowance",
      },
      {
        name: "initiate_payment",
        type: "write",
        sampleArgs: {
          payer: "GBRPYHIL2CI3FNQ4BXLFMNDLFJUNPU2HY3ZMFSHONUCEOASW7QC7OX2H",
          payee: "GA5ZSEJYB37JRC5AVCIA5MOP4RHTM335X2KGX3IHOJAPP5RE34K4KZVN",
          amount: 10000000n,
          memo: "INV-2026-001",
        },
        description: "Initiate single or split payment execution",
      },
      {
        name: "authorize_hold",
        type: "write",
        sampleArgs: {
          preauth_id: "AUTH-882",
          customer: "GBRPYHIL2CI3FNQ4BXLFMNDLFJUNPU2HY3ZMFSHONUCEOASW7QC7OX2H",
          amount: 25000000n,
          ttl_ledgers: 17280,
        },
        description: "Pre-authorize hold and partial capture escrow allocation",
      },
    ],
  },
  Escrow: {
    description: "Multi-party conditional milestone, tender deposit, and retainer escrows",
    methods: [
      {
        name: "get_escrow",
        type: "read",
        sampleArgs: { escrow_id: "ESCROW-9001" },
        description: "Retrieve current state, beneficiaries, and milestones of an escrow",
      },
      {
        name: "create_escrow",
        type: "write",
        sampleArgs: {
          escrow_id: "ESCROW-9001",
          buyer: "GBRPYHIL2CI3FNQ4BXLFMNDLFJUNPU2HY3ZMFSHONUCEOASW7QC7OX2H",
          seller: "GA5ZSEJYB37JRC5AVCIA5MOP4RHTM335X2KGX3IHOJAPP5RE34K4KZVN",
          amount: 50000000n,
          timelock: 1735689600,
        },
        description: "Instantiate a multi-signature time-locked escrow contract",
      },
      {
        name: "dispute_escrow",
        type: "write",
        sampleArgs: { escrow_id: "ESCROW-9001", reason: "Defective delivery and failed inspection" },
        description: "Open dispute and trigger arbitration cooldown",
      },
    ],
  },
  Refund: {
    description: "Goodwill vouchers, automated buyer protection, and arbitration dispute pools",
    methods: [
      {
        name: "get_refund_status",
        type: "read",
        sampleArgs: { refund_id: "REF-404" },
        description: "Check refund eligibility, settlement status, and payout hash",
      },
      {
        name: "issue_goodwill_voucher",
        type: "write",
        sampleArgs: {
          customer: "GBRPYHIL2CI3FNQ4BXLFMNDLFJUNPU2HY3ZMFSHONUCEOASW7QC7OX2H",
          credit_amount: 15000000n,
          expiry_epoch: 1767225600,
        },
        description: "Issue merchant-funded non-expiring goodwill store credit",
      },
      {
        name: "process_rma_refund",
        type: "write",
        sampleArgs: {
          rma_number: "RMA-9921",
          carrier_tracking: "1Z9999999999999999",
          delivery_confirmed: true,
        },
        description: "Process carrier delivery attestation automated refund",
      },
    ],
  },
  Admin: {
    description: "Orchestrator control center, timelocked governance queue, and contract rotation",
    methods: [
      {
        name: "get_system_status",
        type: "read",
        sampleArgs: {},
        description: "Inspect global paused state, active contract addresses, and protocol version",
      },
      {
        name: "set_system_pause",
        type: "write",
        sampleArgs: { paused: false, reason: "Normal operations resumed" },
        description: "Emergency circuit-breaker halt/resume protocol orchestrator",
      },
      {
        name: "rotate_contract",
        type: "write",
        sampleArgs: {
          contract_name: "payment",
          new_contract_id: "CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC",
        },
        description: "Update orchestrator registry to target upgraded contract instance",
      },
    ],
  },
};

export default function ContractSandboxPage() {
  const isMainnet = NETWORK === "mainnet";
  const network = (NETWORK === "standalone" ? "standalone" : "testnet") as "testnet" | "standalone";

  const [selectedContract, setSelectedContract] = useState<string>("Payment");
  const [selectedMethodName, setSelectedMethodName] = useState<string>("get_balance");
  const [walletAddress, setWalletAddress] = useState<string>("");
  const [argsJson, setArgsJson] = useState<string>(
    safeStringify(CONTRACT_DEFINITIONS.Payment.methods[0].sampleArgs, 2)
  );
  const [parsedArgs, setParsedArgs] = useState<Record<string, SandboxArgValue>>(
    CONTRACT_DEFINITIONS.Payment.methods[0].sampleArgs
  );
  const [executionResult, setExecutionResult] = useState<unknown>(null);
  const [executing, setExecuting] = useState<boolean>(false);

  // Hard security guard for Mainnet execution
  if (isMainnet) {
    return (
      <div className="max-w-4xl mx-auto p-8 my-6 bg-amber-50 border border-amber-300 rounded-lg text-amber-900 shadow-sm">
        <div className="flex items-center gap-3 mb-2">
          <span className="text-2xl">⚠️</span>
          <h1 className="text-xl font-bold">Contract Sandbox Disabled on Stellar Mainnet</h1>
        </div>
        <p className="text-sm mt-2 text-amber-800">
          The interactive Soroban contract sandbox executes transactions and simulated calls against live test accounts.
          To protect mainnet funds and avoid unintended on-chain state modifications, the sandbox route is strictly
          read-only and disabled in production mainnet environments.
        </p>
        <p className="text-xs text-amber-700 mt-4">
          Switch to <strong>Testnet</strong> or <strong>Standalone</strong> mode in your deployment configuration to enable the interactive developer sandbox.
        </p>
      </div>
    );
  }

  const currentContractConfig = CONTRACT_DEFINITIONS[selectedContract];
  const currentMethodConfig =
    currentContractConfig?.methods.find((m) => m.name === selectedMethodName) ||
    currentContractConfig?.methods[0];

  const handleContractChange = (newContract: string) => {
    setSelectedContract(newContract);
    const firstMethod = CONTRACT_DEFINITIONS[newContract]?.methods[0];
    if (firstMethod) {
      setSelectedMethodName(firstMethod.name);
      setArgsJson(safeStringify(firstMethod.sampleArgs, 2));
      setParsedArgs(firstMethod.sampleArgs);
    }
  };

  const handleMethodChange = (newMethodName: string) => {
    setSelectedMethodName(newMethodName);
    const methodObj = currentContractConfig?.methods.find((m) => m.name === newMethodName);
    if (methodObj) {
      setArgsJson(safeStringify(methodObj.sampleArgs, 2));
      setParsedArgs(methodObj.sampleArgs);
    }
  };

  const handleArgsTextChange = (text: string) => {
    setArgsJson(text);
    try {
      const parsed: unknown = JSON.parse(text);
      if (parsed !== null && typeof parsed === "object" && !Array.isArray(parsed)) {
        const normalized: Record<string, SandboxArgValue> = {};
        for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
          if (
            value === null ||
            value === undefined ||
            typeof value === "string" ||
            typeof value === "number" ||
            typeof value === "boolean" ||
            typeof value === "bigint"
          ) {
            normalized[key] = value;
          } else {
            normalized[key] = JSON.stringify(value);
          }
        }
        setParsedArgs(normalized);
      }
    } catch {
      // Allow live editing while JSON is temporarily incomplete
    }
  };

  const executeSimulation = async () => {
    setExecuting(true);
    setExecutionResult(null);

    // Simulated sandbox invocation response demonstrating BigInt serialization
    setTimeout(() => {
      setExecutionResult({
        status: "SUCCESS",
        network,
        contract: selectedContract,
        method: selectedMethodName,
        ledger
