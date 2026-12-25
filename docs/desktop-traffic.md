# Desktop traffic controls · Phase 7.9

Use matching development builds on the operator and Linux voters. Open **Remotes → Open → Traffic** on a Locker cluster. The tab reads the active routing policy and replica counters together from the elected leader. The public 0.2.11 release covers volume recovery and predates this view.

## Bring up a gateway

1. Configure [HTTP routes and TLS](ingress.md) in `locker.toml`. [Front Desk](../examples/front-desk/locker.toml) includes two domains, a canary and a rate-limited path. Choose **Deploy project** to review the service and traffic changes together.
2. Check each address, domain and port. **Start here** starts a gateway on this computer using the enrolled operator. For a [shared gateway deployment](gateways.md), select the member whose private address belongs to this host. Type the project name to confirm. A public listener can expose services to other machines.
3. Keep Desktop running. The tray keeps the gateway available. **Stop here** and **Quit Locker** close its sockets, including active connections. Gateways running elsewhere keep serving. When the cluster is unreachable, use **Stop here** on **All remotes** and type the project name. A local listening status confirms the process has bound its sockets. Verify the actual application separately.
4. For a local CA, use the public `operator.ingress/local-ca.pem` beside the operator file. Shared gateways use `operator.ingress/<member>/local-ca.pem`. Scope trust to the test client. Keep all private files on the operator machine.

Desktop starts one local gateway per cluster. It does not start the other gateway processes, register domains, change DNS or alter the system trust store. Use [the gateway guide](gateways.md) to deploy redundant listeners on separate machines. Public ACME needs the explicitly accepted terms in the file and reachable public DNS and listeners.

## Change live traffic

- Select a domain to edit a route. Set the published service, optional canary, percentage and limit per client. A canary needs two stateless services with health checks. A zero rate means unlimited. An omitted burst uses the rate. **Add path** uses an existing domain. Remove an extra path with **Remove path**.
- Use **Preview** and check the before and after values. **Apply changes** rechecks the reviewed deployment on the leader. Reopen the editor if another operator changed it. Save the same settings in `locker.toml` to retain them when redeploying.
- Choose the strategy next to **Service traffic** for round robin, least connections or adaptive balancing. Select a service for active connections and demand by replica. Suggested replicas reflect the autoscaling policy. These are connection measurements, not HTTP request counts.
- On shared HTTPS, **Rotate TLS** increments `tls_revision`. Watch certificate generation and confirm the new leaf with a TLS client. Generation reports issuance to the cluster, not installation on every gateway.
- Change domains, listener addresses, gateway membership, TLS mode and HTTP redirects in the file. The deployment preview highlights changes that require a gateway restart. Desktop closes its gateway if the committed policy exceeds the approved scope.

## Local exercise

The opt-in Desktop test `live_traffic_controls` uses [crew79](../desktop/tests/lab/crew79/locker.toml), three temporary enrolled voters and a Python probe. Use an isolated WSL development guest with the matching Locker binaries, `python:3.13-alpine` cached and `LOCKER_LAB_CHILD=1` on each colocated voter with an open stdin pipe. Set `LOCKER_TEST_LAB` to a disposable directory containing `keys/operator.locker-id` and `LOCKER_TEST_CLI` to the matching absolute CLI path. Deploy the fixture first. From the repository root run

```sh
cargo test --manifest-path desktop/Cargo.toml --release --locked live_traffic_controls -- --ignored --nocapture
```

The test occupies the HTTP port, verifies the error and retries after releasing it. It changes live routes, rotates a shared local certificate, checks HTTP and verified HTTPS, tests a client limit and restores the original weights and balancing strategy. It also checks a stale stop request and stops the local listener from the connection list. Stop the lab project and voters afterward. The fixture configures two gateway names and exercises one Desktop-owned listener.
