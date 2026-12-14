import type { AnalyzeResult_Serialize } from "@/bindings";

export type PlaylistResult = Extract<AnalyzeResult_Serialize, { kind: "playlist" }>;
