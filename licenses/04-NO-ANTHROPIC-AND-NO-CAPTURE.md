# Schedule 4: Comprehensive Anthropic Exclusion & Conduct-Based No-Capture Exclusion

- **Part of**: Koe Strict Non-Commercial License Suite (`LicenseRef-Koe-Strict-NC-2.0`)
- **Master License**: [`../LICENSE`](../LICENSE)
- **Copyright**: Copyright (c) 2026-2027 SilverKurali

This Schedule is a mandatory, inseparable part of `LicenseRef-Koe-Strict-NC-2.0` and carries forward in full the strict scope limitation and reservation of rights originally established in `Koe-NC-NA-1.0`.

This Schedule is a strict limitation on the scope of the license grant and an express reservation of all rights against Excluded Parties, including an express machine-readable and contractual opt-out from text and data mining (including under Article 4(3) of EU Directive 2019/790, Article 30-4 of the Copyright Act of Japan to the extent applicable, and equivalent laws worldwide). No license, permission, immunity, or right of any kind under copyright, patent, database right (including EU Directive 96/9/EC sui generis rights), trade secret, or otherwise is granted to any Excluded Party, absent express prior written terms signed by the Copyright Holder, and none may be implied from public hosting, package registry publication, or distribution of the Work.

---

## 1. Named Anthropic Excluded Entities

"Named Anthropic Excluded Entity" means:

(a) **Anthropic, PBC**, its predecessors, successors, assigns, parent entities, holding companies, and governance or benefit vehicles (including without limitation the Anthropic Long-Term Benefit Trust and Anthropic Public Benefit Fund, LLC);

(b) any direct or indirect subsidiary, acquired company, operating unit, joint venture, special-purpose vehicle, fund, foundation, spin-off, or co-branded venture that is owned, operated, or controlled by Anthropic, PBC (or by any other Named Anthropic Excluded Entity), at any tier of ownership or through one or more intermediaries, as well as any entity that holds more than fifty percent (50%) of the voting interests of, or the power to direct the management or policies of, Anthropic, PBC (or is under common control with Anthropic, PBC). For entities downstream of, invested in by, or affiliated with Anthropic, PBC, "owned, operated, or controlled by" includes:
  1. direct or indirect ownership by Anthropic, PBC or any Named Anthropic Excluded Entity of ten percent (10%) or more of the voting, equity, economic, or governance interests of the entity;
  2. the power of Anthropic, PBC or any Named Anthropic Excluded Entity to direct, appoint, remove, or veto management, board seats, technical direction, or policies, whether through securities, trust terms, or contract; or
  3. operating as a joint venture, acquired brand, exclusive or preferred distribution vehicle, or co-branded enterprise with Anthropic, PBC.

  By way of non-exhaustive illustration and regardless of current or future corporate structure, rebranding, merger, spin-off, or wind-down, Named Anthropic Excluded Entities include:
  - `Bun (Oven)`
  - `Stainless`
  - `Vercept` (including `Vy`)
  - `Coefficient Bio`
  - `Mithril Medicine`
  - `Ode with Anthropic` (the enterprise AI services joint venture formed with Blackstone, Hellman & Friedman, Goldman Sachs, and co-investors)
  - `Fractional AI`
  - `Casper Studios`
  - `Humanloop`
  - `Runhouse` (including any Anthropic-operated Kubetorch assets)
  - `Mendral`
  - `Opaque Systems`

  as well as any entity, brand, or project hereafter acquired by, merged with, invested in at or above the 10% threshold by, or brought under the direct or indirect control of Anthropic, PBC or any Named Anthropic Excluded Entity;

(c) any joint venture partner, strategic partner, co-development partner, research partner, consulting or implementation partner, reseller, marketplace, API proxy, IDE or agent vendor, cloud provider, or hosting/distribution intermediary (including without limitation Amazon Web Services / AWS Bedrock, Google Cloud / Vertex AI, OpenRouter, and similar platforms or partners), when and to the extent acting in collaboration with, funded by, hosting, fine-tuning, evaluating, operating, integrating, reselling, routing requests to, curating or supplying training or evaluation data for, or commercially distributing any model, product, consulting engagement, or service of Anthropic, PBC or any other Named Anthropic Excluded Entity;

(d) any officer, director, trustee, employee, contractor, advisor, consultant, or agent when acting for, on behalf of, funded by, or at the direction of any Named Anthropic Excluded Entity;

(e) any third-party data broker, web-scraping vendor, labeling provider, RL-environment builder, benchmark compiler, or intermediary to the extent collecting, formatting, licensing, selling, or transferring any Covered Artifact (or data derived from it) for or to any Named Anthropic Excluded Entity; and

(f) any crawler, scraper, scanner, indexing system, training pipeline, evaluation harness, model, product, API, SDK generator, agent, or automated service owned, operated, or controlled by any Named Anthropic Excluded Entity (including without limitation Claude, Claude Code, Claude Agent SDK, Claude Platform, Anthropic OSS Scanner, ClaudeBot, Claude-Web, Claude-User, Claude-SearchBot, `anthropic-ai`, and any successor, hosted, API, or internal research model).

---

## 2. Conduct-Based Excluded Entities (No Capture Exclusion)

"Conduct-Based Excluded Entity" means any other public or private entity whose Controlled Group trains, post-trains, or commissions a general-purpose or foundation AI model on publicly available third-party works (directly or via base models or synthetic data) and, for that model, its family, or successors:

(a) **Asymmetric Research Restriction**: offers a public model that blocks or materially degrades lawful scientific, software, defensive security, or AI/ML research (including pretraining, architecture, tokenizer, optimizer, or scaling) by policy, classifier, or capability cap, while keeping an internal or privileged model free of that restriction or cap; or

(b) **Asymmetric VIP Gating**: externally offers or deploys a general-purpose frontier model or capability tier to an invitation-only, discretionarily vetted, government-selected, or exclusive partner group, but withholds substantially equivalent capabilities from the public on practically obtainable, non-discriminatory published terms ("Public Terms").

For this Section 2, "Controlled Group" means the entity, its predecessors, assignors, successors and assigns, any entity controlling, controlled by, or under common control with it (by majority voting ownership or power to direct management or policies), and any coordinating joint venture or funded proxy. Conduct-Based Excluded Entities also include:
- officers, directors, employees, contractors, and agents, solely while acting for such a Controlled Group; and
- any third-party cloud distributor, marketplace, partner, or hosting intermediary, solely while and to the extent it hosts, fine-tunes, evaluates, operates, or commercially distributes a model or service whose restriction or gating triggers Section 2(a) or 2(b), or supplies it training or evaluation data.

**Safe Harbors (strictly for this Section 2 only; NEVER applicable to any Named Anthropic Excluded Entity under Section 1, and NEVER overriding Schedule 1, Schedule 2, or Schedule 3)**: Conduct as to a model does not trigger Section 2 if the Controlled Group (1) publicly releases unrestricted weights of the uncapped or gated model (or a substantially equivalent one) for public use and research; or solely due to (2) narrow safeguards strictly against unlawful acts, CSAM, non-consensual intimate imagery, CBRN weapons, or unauthorized active cyberattacks or malware, never as a pretext for Section 2 conduct; (3) mandatory sanctions, export controls, or binding law; (4) one non-commercial pre-release testing, red-teaming, or rollout window of up to 90 consecutive days from earliest external access across a model family, not reset by renaming or relaunching, after which the model goes generally available, open-weight, or is permanently withdrawn; (5) for Section 2(b) only, strictly internal models, non-commercial academic peer-review checkpoints up to 180 days before publication, bespoke single-client vertical models trained predominantly on that client's proprietary data, or narrow single-domain defensive cyber or bio vetting programs, while the Controlled Group's general-purpose frontier models stay available on Public Terms; or (6) Public Terms pricing, usage quotas, or objective capacity waitlists.

---

## 3. Excluded Parties, Excluded Uses & Anti-Laundering

(a) **"Excluded Party"** means:
  1. any Named Anthropic Excluded Entity under Section 1 and any Conduct-Based Excluded Entity under Section 2; and
  2. any person or entity WHILE accessing, reading, copying, transmitting, indexing, prompting, summarizing, reviewing, modifying, generating derivatives from, evaluating, or otherwise processing any Covered Artifact by means of Claude, Claude Code, Claude Agent SDK, any Anthropic AI model, Anthropic API, Anthropic-hosted service, Stainless hosted tooling, Ode with Anthropic consulting engagement, any third-party cloud, proxy, IDE, or agent routing requests to an Anthropic model (including AWS Bedrock, Google Vertex AI, OpenRouter, or similar platforms), or any restricted or gated model or service operated by a Conduct-Based Excluded Entity. This clause (2) applies strictly to the excluded use and does not otherwise disqualify an independent non-Excluded natural person from exercising strictly personal Non-Commercial rights under this License Suite using non-Excluded tools, models, and services.

(b) **Excluded Uses & Anti-Laundering**: All reservable rights are reserved against any Excluded Party with respect to accessing, copying, crawling, scraping, scanning, caching, indexing, ingesting, pretraining on, post-training on, fine-tuning on, reinforcing on, distilling from, evaluating on, benchmarking on, creating embeddings or RAG indexes from, generating synthetic data or reward signals from, modifying, bundling, distributing, executing, or otherwise using any Covered Artifact, in whole or in part, for any purpose whatsoever ("Excluded Uses"). No party may circumvent this Schedule by laundering any Covered Artifact through synthetic rewrites, summaries, AST transformations, distilled weights, third-party datasets, or clean-room intermediaries for the benefit of any Excluded Party.

(c) **No Pass-Through**: No licensee or data intermediary may sublicense, transfer, sell, curate, contribute, or knowingly supply any Covered Artifact to or for the benefit of an Excluded Party.

---

## 4. Change-of-Control, Acquisition, Partnership & Status-Flip Termination

(a) **Acquisition or Partnership with Anthropic**: If any previously eligible entity or project is acquired by, merges into, enters a joint venture, co-branded venture, or covered strategic or distribution partnership with, or otherwise comes under the direct or indirect control of Anthropic, PBC or any Named Anthropic Excluded Entity, all rights granted to that entity under this License Suite (or, for a scoped partner under Section 1(c), all rights relating to the covered collaboration) terminate **automatically and immediately** upon the effective date of such transaction, partnership, or control, including with respect to previously obtained copies, internal forks, and derivative works.

(b) **Conduct-Based Status Flip & Exit Ramp (Section 2 Only)**: On becoming a Conduct-Based Excluded Entity (and provided the entity is NOT a Named Anthropic Excluded Entity under Section 1), its rights end immediately and prospectively: no rights in later versions and no new or continuing Excluded Use on any copy. It and every member of its Controlled Group stay excluded until 30 consecutive days of publicly verifiable cure of all triggering conduct (e.g., satisfying Safe Harbor (1) of Section 2); a Section 2 intermediary is cured 30 consecutive days after ceasing the covered activity or when its principal completes its cure. **Named Anthropic Excluded Entities under Section 1 have NO automatic exit ramp** and remain permanently excluded absent express prior written terms signed by the Copyright Holder.
