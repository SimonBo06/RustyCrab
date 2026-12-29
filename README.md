# Start the cluster:
podman start kind-cluster-control-plane

# Port-Forarding:
kubectl port-forward services/postgres 5432:5432 -n biletado 