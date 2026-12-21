# PLATFORM-01 — multi-platform setup + GPU orchestration (mock)

Multiple organisations setup time consuming hai — Hugging Face,
Kaggle GPU, Colab+Kaggle dono ka GPU saath utilise karna, jo baki
platform offer nahi karte woh yahan hoga. LinkedIn list (Anthropic
context engineering, OpenAI eval-driven, Cursor, Perplexity RAG, Vercel
AI SDK, LangChain, ElevenLabs, AlphaEvolve, Stripe fraud, Hugging Face,
AutoGen, NVIDIA inference) se seekh `nexus platform lessons` mein
ranked hai, credit ke saath.

## Command

```
nexus platform demo                 # mock plan + run + failover, numbers ke saath
nexus platform lessons              # ranked seekh + differentiators
nexus platform plan <spec.json>     # apna spec: {name, shards, platforms[], secretRefs[]}
```

## Kya hota hai

- Catalog prefed: kaggle (T4x2, ~30 GPU-h/week published quota, 12h
  session), colab (T4, quota unpublished/guaranteed nahi, 12h cap, idle
  disconnect), huggingface (ZeroGPU shared). Har platform ke setup steps
  pehle se likhe hain — human ceremony sirf ek baar, baaki deterministic.
- Shard allocation capacity hisaab se (gpu_count / shard_secs),
  deterministic largest-remainder, kul exact. Demo 120 shard:
  kaggle 83, colab 23, huggingface 14.
- Quota guard: published quota se zyada estimated GPU-hours ho toh job
  shuru hi nahi hota (PLATFORM_QUOTA_EXCEEDED) — beech mein rukna sabse
  bura hai.
- Credential plain spec mein refuse (PLATFORM_CREDENTIAL_PLAIN_REFUSED);
  sirf `secretRefs` naam jaata hai, value model ko dikhti nahi.
- Mock run parallel threads par, shard id se bandha kaam: ek platform
  fail ho toh failover, duplicate kabhi nahi, result checksum platform
  badalne se nahi badalta.

## Numbers (VM 1.5 shared CPU, release, mock)

- Orchestration (plan+dispatch+collect) p50 0.27ms, n=20, 120 shard.
- Model makespan 1265s vs sequential model 3770s (~3x) — ye declared
  model estimate hai (shard_secs per platform), measured GPU time nahi.
- Manual setup model kul 65 min (25+20+20) — declared estimate hai,
  haath se naapa nahi. Ek command plan usi ko ek baar ke ceremony +
  deterministic steps mein badalta hai; asli bachat asli account par
  naapni baaki hai.

## Honest limits

- Mock adapters hain: asli account/login/GPU bilkul nahi chhua. Asli
  raasta human ceremony (profile vault) + secretRef + har platform ka
  API/notebook automation hai — woh agla kadam hai, ToS ke andar.
- Colab/HF quota unpublished hai; catalog ke number planning aid hain,
  guarantee nahi. Kaggle ~30h/week published hai (2026-12 ke sources).
- Shard kaam mock checksum hai; asli training shard checkpoint/resume
  ke saath jodna baaki hai.
