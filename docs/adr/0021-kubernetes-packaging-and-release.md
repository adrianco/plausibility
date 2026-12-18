# 21. Kubernetes packaging and release

Status: accepted · 16 December 2026 · implemented (`deploy/kubernetes`, `.github/workflows/release.yml`, `.github/workflows/kubernetes.yml`); end-to-end test runs in CI on kind, not yet on a production cluster · v0.1.0 built 17 December 2026

## Context

The processor and the cold-path service existed as code, an `ocb` builder configuration and a local smoke test, but nobody could install them on an OpenTelemetry-based system without building from source. Most such systems run on Kubernetes and already manage collectors with the OpenTelemetry Helm chart or Operator.

## Decision

- **Topology: a gateway.** Plausibility runs as a Collector gateway Deployment that agents and SDKs send OTLP to, not as a DaemonSet agent. The hot path keeps state per series, so every point of a series must reach the same instance. A gateway gives that with one replica; for more than one, agents route with the contrib `loadbalancing` exporter (`routing_key: streamID`). The cold path is one replica shared by all gateways.
- **Two images on GHCR.** `plausibility-collector` is the `ocb` distribution from `go/collector/builder-config.yaml`, now with the OTLP and OTLP/HTTP exporters, `memory_limiter` and `health_check`, on distroless static (cross-compiled, amd64 and arm64). `plausibility-cold` is `plausibility-cold-grpc` on distroless cc, built natively on amd64 and arm64 runners and merged into one manifest list. Both run as non-root with a read-only root filesystem.
- **Manifests as kustomize, plus Helm values.** `deploy/kubernetes/base` (collector and cold path), `deploy/kubernetes/cold` (the cold path alone), and `deploy/kubernetes/helm/values.yaml` for the upstream OpenTelemetry Collector chart, rather than a chart of our own. Default image tag `main`; a release pins the tag.
- **Releases are drafts.** A `v*` tag builds the images (`X.Y.Z` and `latest`), binaries for running without Kubernetes, `install.yaml` and `install-cold.yaml` rendered with pinned tags, the Helm values and the `deploy/kubernetes` directory, and attaches them to a draft GitHub release for the owner to publish. Pushes to `main` that change the images' inputs rebuild the `main` images.
- **Tested end to end in CI.** `deploy/kubernetes/kind-test.sh` builds both images, deploys to kind (kustomize and Helm variants), plays simulator traffic over OTLP, and checks that the five verdict labels reach Prometheus and that the cold path received batches.

## Consequences

Install is one `kubectl apply`. The in-cluster default `expected_interval` is 60 s (the SDK's export interval), not the simulator's per-metric rules, so sites must set it to their interval for `MISSING` and `INFREQUENT` to be meaningful. The cold path's topology checks (hazards 2, 4, 9) need a declared topology (`cold/topology.jsonl`); without one only the data-alone checks run. New GHCR packages are private until the owner makes them public. Publishing the first release ends the standing approval to push without per-PR confirmation (ADR 16 amendment).

## Amendment, 17 December 2026: first release build

v0.1.0 needed four workflow fixes before it built: archive paths relative to the workspace, cargo fetching git dependencies with the git CLI (libgit2 failed on a submodule), `macos-15` for the darwin binaries (the `macos-14` image was retired), and the release job downloading only its own artifacts (`docker/build-push-action` also uploads `.dockerbuild` records, which `download-artifact` cannot extract). The tag was moved while the release was an unpublished draft; once published, a fix needs a new version.

