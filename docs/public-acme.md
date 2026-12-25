# Public DNS and the ACME certificate lifecycle

The public drill is pending a dedicated gateway, a test name and separate approval for a Let's Encrypt staging account. The local drill runs independently. Keep `locker.wiki` and `www.locker.wiki` on GitHub Pages. Do not repoint either name or copy its certificates.

## What ran on December 25, 2026

| Check | Result | Boundary |
| --- | --- | --- |
| Public DNS and HTTPS | All four IPv4 addresses for `locker.wiki` returned 200. The four IPv4 and four IPv6 addresses for `www` returned 301 to `https://locker.wiki/`. All 12 handshakes passed hostname and trust checks over TLS 1.3. | The GitHub Pages certificate listed March 25, 2027 as its expiry date. These checks cover the documentation site only. |
| Staging reachability | The Let's Encrypt staging directory returned the expected endpoints. HEAD on its nonce endpoint returned 200 with a replay nonce. | Read only. No public account registration, orders or DNS changes. |
| Issuance and failover | Pebble validated HTTP-01 through Locker. Both gateways served the same leaf. With the issuing gateway stopped, its peer recovered the same ACME credentials and automatically renewed the leaf. | Three Raft voters, a front listener and two gateway runtimes on one Windows x64 host. Worker health was simulated. |
| Rejoin and cold restart | The two runs completed 99 and 98 verified TLS probes respectively during the renewal interval, with zero failures. The returning gateway served the new leaf. In the second run both gateways then restarted with the CA and test DNS offline and recovered that same leaf. | Each interval was about 24 seconds. The TLS probe checks hostname validation and the expected 421 for mismatched HTTP authority. It does not measure application availability. |

## Repeat the local tests

Use [Pebble v2.10.3](https://github.com/letsencrypt/pebble/releases/tag/v2.10.3). Put the verified `pebble` and `pebble-challtestsrv` executables on PATH for the test shell. Run from the repository root.

```sh
cargo test --locked -p locker --bin locker shared_http01_renews_after_issuer_loss -- --ignored --nocapture
python3 -B scripts/test-public-acme.py
```

The [Rust drill](../src/cluster/fleet/tests/pebble.rs) creates disposable credentials and loopback sockets. The DNS helper serves only DNS and its control interface. Challenge traffic goes to Locker. Authorization reuse is disabled. The test binary accepts only the lab hostname and a loopback directory pinned to a temporary root. Release builds retain their fixed public directories. The 36-second certificate exercises Locker's normal renewal threshold without moving the system clock. The test checks that the challenge records are gone and exactly two certificate generations were installed.

The Python tests exercise failure cases offline. The following optional [read-only checks](../scripts/check-public-acme.py) use Python 3.10+ with its standard library, the system resolver and Google Public DNS over HTTPS. They query A, AAAA and CAA, report aliases, check the staging directory and request a nonce with HEAD. The client connects to every public address directly, sends SNI and verifies the certificate. It never follows redirects, submits an ACME order or alters trust settings.

```sh
python3 scripts/check-public-acme.py locker.wiki
python3 scripts/check-public-acme.py www.locker.wiki
```

## Future public drill

### 1. Prove reachability before asking for a certificate

Use a disposable [Night Shift](../examples/night-shift/locker.toml) project and its `desk.py`, matching Locker builds and a separate operator identity. Enroll three voters as in the [gateway guide](gateways.md). Replace the sample peer addresses and every route hostname. Use private reachable addresses for the two gateway endpoints and allow only trusted peers on those ports. Keep voter ports and raw service ports private.

Use a dedicated test hostname with public TCP 80 for [HTTP-01](https://letsencrypt.org/docs/challenge-types/#http-01-challenge) and TCP 443 for HTTPS. Use TCP passthrough if there is a load balancer. Ensure both paths reach Locker without intermediary TLS termination or authentication. For this first drill a single Linux gateway host can run both named processes. This tests process loss. Testing host loss also requires redundant front addresses or a healthy load balancer.

Configure the HTTP and HTTPS listeners on the proper interface and use port 443 for the HTTPS listener so redirects match. Run with permission to bind these ports. Keep `redirect_https = true`, `tls = "local"` and `tls_revision = 0`. Leave `accept_acme_terms` unset. Use an external client with the repository scripts and set `HOST` and `IP` to the dedicated hostname and its expected public address. Repeat `--address` for each additional A or AAAA record on **every** probe.

```sh
python3 scripts/check-public-acme.py "$HOST" --address "$IP" --dns-only
```

Stop on stale records or unexpected addresses. Review inherited CAA policy and any alias chain for issuance restrictions. The printed CAA answers alone cannot establish permission. Check that every advertised address works from outside the gateway network.

Run `locker plan` and `locker up` from the enrolled project. Start `locker fleet ingress --gateway north` and `locker fleet ingress --gateway south` in separate sessions. Copy only the lab's public `local-ca.pem` to the test client. Set `CA` to its path and define this shell function from the repository root.

```sh
probe_locker_ingress() {
    python3 scripts/check-public-acme.py "$HOST" --address "$IP" --ca "$CA" "$@"
}
probe_locker_ingress --gateway north --gateway south
```

Require a 404 for an unknown HTTP challenge, a 308 to the exact HTTPS URL for ordinary HTTP, and a valid Night Shift response from both gateways over HTTPS. All addresses and gateways must present one matching leaf. A failed command exits nonzero. Resolve any failure before proceeding.

### 2. Stop for explicit staging approval

Only after approval for the dedicated name and acceptance of the [subscriber agreement](https://letsencrypt.org/repository/), stop the two lab gateways. Change `tls` to `"staging"` and explicitly set `accept_acme_terms = true`. Keep production disabled. Review the plan, apply it, then restart both gateways. Starting ingress now creates a staging account and places an order. Keep gateway credentials private.

On the client set `CA` to a PEM bundle containing only the current [Let's Encrypt staging roots](https://letsencrypt.org/docs/staging-environment/). Never install them into system trust. Repeat the two-gateway probe and save its 64-digit `sha256` as `FIRST`. Also record the validity dates, gateway names and UTC time. Keep the HTTP listener reachable throughout renewal.

### 3. Check failover, rotation and recovery

Stop only the gateway that created the staging account. Identify it by the presence of `Staging-account.json` under its private ingress directory. Do not print the file. Set `SURVIVOR` to the other member's name.

```sh
probe_locker_ingress --gateway "$SURVIVOR" --expect-leaf "$FIRST"
```

Increment `tls_revision` once and run `locker plan` and `locker up`. Wait for the next shared certificate generation. This is a forced reissue. Test the survivor, save the new fingerprint as `SECOND`, then restart the stopped gateway and check convergence.

```sh
probe_locker_ingress --gateway "$SURVIVOR" --previous-leaf "$FIRST"
# After recording SECOND and restarting the stopped gateway
probe_locker_ingress --gateway north --gateway south --expect-leaf "$SECOND"
```

To verify scheduled public renewal, leave the revision unchanged through two thirds of the observed certificate lifetime and allow for order processing. Repeat with both gateways and `--previous-leaf "$SECOND"`. Record the new fingerprint and dates. A forced revision alone does not establish automatic renewal. Record any gap or failed request separately.

After testing, stop the disposable gateways, run `locker down` for the lab project and remove only the dedicated DNS records, test resources and temporary client roots. Protect or retire the lab identities and journals according to the operator's retention plan. Keep evidence free of keys, account files, tickets and ACME tokens.
