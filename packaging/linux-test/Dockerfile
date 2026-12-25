# The Linux test box, for trying GitViber's Linux build from a Mac (scripts/linux-test.sh builds
# and drives it): x86_64 Arch with the WPE WebKit the browser tab links, Xvfb + xdotool for X11,
# and headless sway + wayvnc + vncdo for Wayland. A real GPU needs a real machine.
FROM archlinux

# The toolchain channel, from rust-toolchain.toml (scripts/linux-test.sh image passes it).
ARG RUST_TOOLCHAIN=1.100

# pacman's own sandbox can't make namespaces inside Docker.
RUN sed -i '/^\[options\]/a DisableSandbox' /etc/pacman.conf \
 && pacman -Syu --noconfirm --needed \
      base base-devel clang mold meson scdoc git rustup python-pip \
      wpewebkit gtk3 fontconfig ttf-dejavu libxkbcommon-x11 alsa-lib \
      mesa vulkan-icd-loader vulkan-swrast \
      xorg-server-xvfb xdotool xclip imagemagick tesseract tesseract-data-eng \
      sway wayvnc grim wtype \
 && pacman -Scc --noconfirm \
 && useradd -m -u 1000 tester \
 && mkdir -p /target /work \
 && chown tester:tester /target /work \
 && chmod 777 /work

# sway refuses to start with the file capabilities its package sets; a plain copy drops them.
RUN cp /usr/bin/sway /usr/local/bin/sway-nocap

# Wayland clients only get clicks through the VNC server, so vncdo drives them.
RUN python -m venv /opt/vnc && /opt/vnc/bin/pip install --no-cache-dir vncdotool \
 && chmod -R a+rX /opt/vnc

# /target, ~/.cargo and ~/.rustup are volumes in the container (scripts/linux-test.sh up); they
# start from what the image holds here.
USER tester
ENV PATH=/home/tester/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    CARGO_TARGET_DIR=/target \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=clang \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold" \
    LANG=C.UTF-8
RUN rustup toolchain install "$RUST_TOOLCHAIN" --profile minimal -c rustfmt -c clippy \
 && rustup default "$RUST_TOOLCHAIN" \
 && git config --global user.name tester && git config --global user.email t@t \
 && git init -q ~/demo && cd ~/demo && printf '# demo\n' > README.md \
 && git add . && git commit -qm init

WORKDIR /src
CMD ["sleep", "infinity"]
