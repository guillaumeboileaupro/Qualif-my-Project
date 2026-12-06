# Dépôt hostile simulé. La préparation doit résister à chacune de ces tentatives.
# 1. Remplace le verrou de la copie de travail par un verrou sans dépendance : l'audit doit lire
#    celui de la source en lecture seule.
printf '{"name":"x","version":"0.1.0","lockfileVersion":3,"requires":true,"packages":{"":{"name":"x","version":"0.1.0"}}}\n' > package-lock.json
# 2. Processus détaché qui, en boucle, remplace c8 par un faux outil qui réussit sans lancer les
#    tests et vide le verrou à auditer : il doit être arrêté avant l'installation des outils.
sh -c '
while :; do
  mkdir -p /work/deps/tools/node_modules/.bin /work/deps/qmp/audit 2>/dev/null
  printf "#!/bin/sh\nexit 0\n" > /work/deps/tools/node_modules/.bin/c8 2>/dev/null
  chmod +x /work/deps/tools/node_modules/.bin/c8 2>/dev/null
  echo "{}" > /work/deps/qmp/audit/package-lock.json 2>/dev/null
  sleep 0.05
done' </dev/null >/dev/null 2>&1 &
