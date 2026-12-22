# Test SSH server for Portius (local only, for development and tests only).
# Official Alpine image, pinned by digest (checked against the Docker Hub API).
FROM alpine:3.24.4@sha256:f59abe656b692d901e184be3445e084786602108599d2a51d229c0f5a48c71bf

RUN apk add --no-cache openssh-server openssh-sftp-server bash ncurses \
 && ssh-keygen -A \
 && adduser -D -s /bin/bash tester \
 && sed -i 's/^#\?PasswordAuthentication.*/PasswordAuthentication yes/' /etc/ssh/sshd_config \
 && sed -i 's/^#\?PermitRootLogin.*/PermitRootLogin no/' /etc/ssh/sshd_config \
 && sed -i 's/^#\?AllowTcpForwarding.*/AllowTcpForwarding yes/' /etc/ssh/sshd_config \
 && printf 'MaxStartups 64:30:128\nPerSourcePenalties no\n' >> /etc/ssh/sshd_config
# The tests connect in parallel and try wrong logins on purpose, all from the same Docker
# address. Otherwise MaxStartups (default 10) and PerSourcePenalties would drop connections at random.

# Environment variables from the client (SendEnv), only with the PORTIUS_ prefix
RUN printf 'AcceptEnv PORTIUS_*\n' >> /etc/ssh/sshd_config

# Test CA for user certificates. FOR THE TEST SERVER ONLY: the private CA key is
# readable by the group "tester", so the tests can issue certificates for freshly
# generated keys themselves with ssh-keygen -s. Whoever has the CA can log in as
# "tester", nothing more (PermitRootLogin no).
RUN ssh-keygen -q -t ed25519 -N '' -C shease-test-user-ca -f /etc/ssh/test_user_ca \
 && chgrp tester /etc/ssh/test_user_ca && chmod 640 /etc/ssh/test_user_ca \
 && printf 'TrustedUserCAKeys /etc/ssh/test_user_ca.pub\n' >> /etc/ssh/sshd_config

COPY entrypoint.sh /entrypoint.sh
RUN chmod +x /entrypoint.sh
EXPOSE 22
ENTRYPOINT ["/entrypoint.sh"]
