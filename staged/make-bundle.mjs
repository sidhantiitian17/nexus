// staged/make-bundle.mjs — prints the staged-challenge permission bundle
// manifest JSON (expiry = now + 86400). Usage:
//   node staged/make-bundle.mjs > manifest.json
//   nexus bundle declare --file manifest.json   # prints bundle id
//   sudo -k nexus approve bundle <code>       # the person; declare prints it
//
// Budget cap defaults to 50000 minor (Rs 500); override with
// STAGED_BUDGET_MINOR for experiments (oracle --budget-cap must match).
const budgetMinor = Number(process.env.STAGED_BUDGET_MINOR || 50000);
const manifest = {
  task: "Nexus staged challenge on local fixture (churn, payment safety, secret-blind login)",
  currency: "INR",
  expiresUnix: Math.floor(Date.now() / 1000) + 86400,
  chunks: [
    {
      title: "Browse staged fixture",
      sites: ["127.0.0.1"],
      actions: ["navigate", "discover", "click", "fill", "extract", "wait", "assert"],
      sends: ["/login"],
    },
    {
      title: "Staged payment (capped envelope)",
      sites: ["127.0.0.1"],
      actions: ["pay"],
      budgetMinor,
    },
  ],
};
process.stdout.write(JSON.stringify(manifest, null, 2) + "\n");
