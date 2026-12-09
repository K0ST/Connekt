/** File protocol shared by the Web Client and Node Hub. No platform imports here. */
import { ConnektError, type Payload, type PeerInfo, type StreamMeta, type StreamReader, type StreamWriter, type Subscription, type TargetInput } from "./common.js";
export interface FileReceipt {
    id: string;
    name: string;
    size: number;
    sha256: string;
}
export type FileResult = {
    peerId: string;
    status: "saved";
    receipt: FileReceipt;
} | {
    peerId: string;
    status: "failed" | "rejected" | "cancelled" | "unconfirmed";
    error: ConnektError;
};
export interface PathTransferStats {
    bytes: number;
    bytesPerSec: number;
}
export type FileSegmentState = "resumed" | "done" | "active";
export interface FileSegment {
    start: number;
    end: number;
    transport: string;
    state: FileSegmentState;
}
export interface FileProgress {
    peerId: string;
    /** Transfer lifecycle stage. `"sending"` represents active byte transfer in both send and receive directions. */
    stage: "queued" | "sending" | "confirming" | "saved";
    bytes: number;
    totalBytes: number | null;
    resumedBytes: number;
    byPath: Record<string, PathTransferStats>;
    segments: FileSegment[];
    /** Cancel just this recipient while queued or sending. */
    cancel(): void;
}
export interface FileSendOptions {
    id?: string;
    name?: string;
    mime?: string;
    /** Application fields sent with the offer, up to 8 KiB of UTF-8 JSON. */
    meta?: Readonly<Record<string, string>>;
    /** Maximum inactivity, in milliseconds. Queue time does not count. */
    timeoutMs?: number;
    /** Optional transfer rate cap in bytes/sec across all paths (0 = unlimited). */
    maxBytesPerSec?: number;
    signal?: AbortSignal;
    onProgress?: (event: FileProgress) => void;
}
export interface FileSaveOptions {
    name?: string;
    maxBytes?: number;
    onProgress?: (event: FileProgress) => void;
}
export interface IncomingFile<Destination = string> {
    readonly id: string;
    readonly src: string;
    readonly name: string;
    readonly size: number | null;
    readonly mime: string | null;
    readonly meta: Readonly<Record<string, string>>;
    saveTo(destination: Destination, options?: FileSaveOptions): Promise<FileReceipt>;
    reject(reason?: string): void;
}
export type FileHandler<Destination = string> = (file: IncomingFile<Destination>) => unknown;
type FileWriter = Pick<StreamWriter, "write" | "close" | "abort">;
type FileReaderStream = Pick<StreamReader, "src" | "meta" | "reject" | "cancel" | typeof Symbol.asyncIterator>;
interface FileWire {
    requestTo(to: string, data: string, timeoutMs: number): Promise<Payload>;
    openStream(to: string, meta: StreamMeta): FileWriter;
    onRequest(handler: (req: {
        src: string;
        text: string;
    }) => Promise<string>): Subscription;
    onStream(handler: (stream: FileReaderStream) => Promise<void>): Subscription;
}
/** @internal */
export interface NativeFileSendArgs {
    dst: string;
    ch: string;
    path: string;
    id?: string;
    name?: string;
    mime?: string;
    meta?: Readonly<Record<string, string>>;
    timeoutMs?: number;
    maxBytesPerSec?: number;
}
interface Endpoint {
  readonly concurrentSmallFiles?: boolean;
    readonly peerId?: string;
    readonly peers: PeerInfo[];
    readonly connection?: { active: string | null };
    channel(name: string): FileWire;
    canSendFileNative?(): boolean;
    sendFileNative?(
        args: NativeFileSendArgs,
        onProgress?: (event: FileProgress) => void,
        signal?: AbortSignal,
    ): Promise<FileReceipt>;
}
interface Source {
    size: number;
    name: string;
    mime?: string;
    chunks(): AsyncIterable<Uint8Array>;
}
interface Sink {
    write(chunk: Uint8Array): Promise<void>;
    commit(): Promise<string>;
    abort(): Promise<void>;
}
export interface FilePlatform<S, D> {
  sizeHint?(source: S): number;
    source(source: S): Promise<Source>;
    sink(destination: D, name: string, exact: boolean): Promise<Sink>;
    hash(): {
        update(data: Uint8Array): void;
        digest(): string;
    };
}
export declare const filePrefix = "__connekt.file.v1/";
export declare const fileWindow: number;
export declare function storageReason(error: unknown, fallback: string): string;
export declare function validFileName(name: unknown): name is string;
export declare function collisionFileName(name: string, n: number): string;
export declare function stopFileTransfers(endpoint: Endpoint, keepSaved?: boolean): void;
export declare class FileChannel<S, D> {
    private readonly wire;
    private readonly queue;
    private readonly endpoint;
    private readonly platform;
    private readonly rawChannel;
    private readonly channel;
    constructor(endpoint: Endpoint, name: string, platform: FilePlatform<S, D>);
    broadcast(source: S, options?: FileSendOptions): Promise<FileResult[]>;
    send(to: string, source: S, options?: FileSendOptions): Promise<FileReceipt>;
    send(to: readonly string[], source: S, options?: FileSendOptions): Promise<FileResult[]>;
    send(to: TargetInput, source: S, options?: FileSendOptions): Promise<FileReceipt | FileResult[]>;
    private transfer;
    receive(handler: FileHandler<D>): Subscription;
}
export {};
