# Start the cluster:
podman start kind-cluster-control-plane

# Port-Forarding:
kubectl port-forward services/postgres 5432:5432 -n biletado 

# Build Image
export TAG="ghcr.io/simonbo06/rustycrab:local-dev" && podman build -t "$TAG" . && kind load image-archive -n kind-cluster <(podman save "$TAG" --format oci-archive) && kubectl rollout restart deployment reservations -n biletado && kubectl rollout status deployment reservations -n biletado --timeout=120s