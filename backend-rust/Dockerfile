# The only context is the staged runtime tree produced by scripts/image.sh.
FROM scratch
COPY rootfs/ /
USER 65532:65532
ENTRYPOINT ["/demeter"]
