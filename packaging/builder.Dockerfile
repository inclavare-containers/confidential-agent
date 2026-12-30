ARG BASE_IMAGE
FROM ${BASE_IMAGE}
RUN --mount=type=bind,target=/inputs \
    dnf -y --setopt=max_parallel_downloads=10 install /inputs/shelter.rpm $(rpm -qp --suggests /inputs/shelter.rpm) hostname podman && \
    dnf clean all
ENV PATH=/usr/libexec/shelter/bin:${PATH}
ENTRYPOINT ["/usr/bin/shelter"]
