import test from "node:test";
import assert from "node:assert/strict";
import { RelayerError } from "../dist/errors.js";
import {
  FakeRpc,
  makeRelayer,
  makeConfig,
  makeInnerTransaction,
} from "./helpers.mjs";

function requestFor(transaction, extra = {}) {
  return { transactionXdr: transaction.toXDR(), ...extra };
}

async function expectTimeout(promise) {
  await assert.rejects(promise, (error) => {
    assert.ok(error instanceof RelayerError);
    assert.equal(error.code, "CONFIRMATION_TIMEOUT");
    return true;
  });
}

test("CONFIRMATION_TIMEOUT holds quota until a later confirmed finality result", async () => {
  const rpc = new FakeRpc({
    getTransactionHandler: () => ({ status: "NOT_FOUND" }),
  });
  const config = makeConfig({ confirmationTimeoutMs: 5, pollIntervalMs: 1 });
  const { service, quotaStore, ledger } = makeRelayer({ config, rpc });
  const { transaction, source } = makeInnerTransaction();

  await expectTimeout(service.sponsor(requestFor(transaction, { merchantId: "merchant-timeout" })));
  assert.equal(quotaStore.usage("customer", source.publicKey()), 1);
  assert.equal(quotaStore.usage("merchant", "merchant-timeout"), 1);

  rpc.getTransactionHandler = () => ({ status: "SUCCESS", resultXdr: "result" });
  const reconciliationHash = "hash-1";
  assert.equal(await service.reconcile(reconciliationHash), "SUCCESS");
  assert.equal(quotaStore.usage("customer", source.publicKey()), 1);
  assert.equal(quotaStore.usage("merchant", "merchant-timeout"), 1);
  assert.equal(ledger.records.length, 1);
  assert.equal(await service.reconcile(reconciliationHash), "SUCCESS");
  assert.equal(ledger.records.length, 1);
});

test("CONFIRMATION_TIMEOUT releases quota only after EXPIRED is proven", async () => {
  const rpc = new FakeRpc({
    getTransactionHandler: () => ({ status: "NOT_FOUND" }),
  });
  const config = makeConfig({ confirmationTimeoutMs: 5, pollIntervalMs: 1 });
  const { service, quotaStore } = makeRelayer({ config, rpc });
  const { transaction, source } = makeInnerTransaction();

  await expectTimeout(service.sponsor(requestFor(transaction, { merchantId: "merchant-expire" })));
  assert.equal(quotaStore.usage("customer", source.publicKey()), 1);
  assert.equal(quotaStore.usage("merchant", "merchant-expire"), 1);

  rpc.getTransactionHandler = () => ({ status: "EXPIRED" });
  assert.equal(await service.reconcile("hash-1"), "EXPIRED");
  assert.equal(quotaStore.usage("customer", source.publicKey()), 0);
  assert.equal(quotaStore.usage("merchant", "merchant-expire"), 0);
  assert.equal(await service.reconcile("hash-1"), "EXPIRED");
  assert.equal(quotaStore.usage("customer", source.publicKey()), 0);
});
