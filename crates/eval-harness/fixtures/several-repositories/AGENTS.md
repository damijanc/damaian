# Invoices

Three repositories make up this project. A change to an interface goes through
them in this order: `api-contract` first, then `backend`, then `web-client`.

- `api-contract` describes the API. The other two follow it.
- `backend` is PHP. Its tests run in Docker with `make test`.
- `web-client` is TypeScript. Its tests run with `npm test`.

Read `docs/invoices.md` before you change how an amount is calculated.

## Check of the contract

In `api-contract`:

```sh
grep -c _cents openapi.yaml
```
