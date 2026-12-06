"use strict";
// Opérations factices avec anomalies connues (voir ../../README.md).

function add(a, b) {
  return a + b;
}

function isEven(n) {
  // Anomalie connue : renvoie l'inverse du résultat attendu.
  return n % 2 === 1;
}

module.exports = { add, isEven };
