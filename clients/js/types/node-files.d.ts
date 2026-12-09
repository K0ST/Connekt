import type { FilePlatform } from "./files.js";
import type { BigIntStats } from "node:fs";
import type { link } from "node:fs/promises";
type LocalPublish = (source: string, target: string, info: BigIntStats) => Promise<void>;
export declare function createNodeFiles(publish?: LocalPublish, hardLink?: typeof link): FilePlatform<string, string>;
export declare function sidecarPublisher(binary: string, cwd: string, env: NodeJS.ProcessEnv): LocalPublish;
export declare const nodeFiles: FilePlatform<string, string>;
