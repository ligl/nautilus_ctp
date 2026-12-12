# Test data

Tracked fixtures and reference market data live here. All owner-local SDK files, raw captures, settlement bodies and validation reports belong under ignored `test_data/local/`; see [evidence storage contract](../docs/testing/evidence-storage.md). Do not commit or upload private raw evidence. The source paths in historical fixture provenance below remain unchanged.

## CTP instrument fixture

`shfe_rb2701.json` contains the instrument data and receive timestamp from the SimNow first front captured by CTP-INSTRUMENT-ORDER-057. The source is the `instrument` row for `rb2701` in `target/test-environment-state/simnow-first/run-1796101561679522526-5/events.jsonl`. The original query can be replayed through the [LiveNode validation](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/ctp-instrument-order-validation.md).

`shfe_rb2701_quote.json` contains the top-of-book fields and receive timestamp of the first valid `rb2701` quote from the same capture. Its blank exchange field exercises matching against the checked contract definition.
