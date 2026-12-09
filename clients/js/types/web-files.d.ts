import { type FilePlatform, type FileProgress, type IncomingFile as Offer, type FileHandler as Handler } from "./files.js";
export type WebFileDestination = Pick<FileSystemFileHandle, "name" | "createWritable"> & Partial<Pick<FileSystemFileHandle, "isSameEntry">>;
export interface FileSaveOptions {
    /** Override the saved file name (must be a safe portable file name). */
    name?: string;
    /** Inclusive byte limit, enforced even if the sender cannot declare a size. */
    maxBytes?: number;
    onProgress?: (event: FileProgress) => void;
}
export interface IncomingFile extends Omit<Offer<unknown>, "saveTo"> {
    /** Save under the origin's private connekt/inbox directory. */
    save(options?: FileSaveOptions): Promise<FileSystemFileHandle>;
    /** Choose a free name in an authorized directory. */
    saveTo(directory: FileSystemDirectoryHandle, options?: FileSaveOptions): Promise<FileSystemFileHandle>;
    /** Replace the selected handle's contents only after verification. */
    saveAs<T extends WebFileDestination>(target: T, options?: Omit<FileSaveOptions, "name">): Promise<T>;
    /** Receive into memory and return a verified Blob (works on Safari, Firefox, iOS, and HTTP LAN). */
    saveAsBlob(options?: Omit<FileSaveOptions, "name">): Promise<Blob>;
}
export type FileHandler = (file: IncomingFile) => unknown;
type WebTarget = {
    kind: "file";
    handle: WebFileDestination;
} | {
    kind: "private";
    handle?: FileSystemFileHandle;
} | {
    kind: "directory";
    directory: FileSystemDirectoryHandle;
    handle?: FileSystemFileHandle;
} | {
    kind: "blob";
    mime: string;
    blob?: Blob;
};
export declare function webFileHandler(handler: FileHandler): Handler<WebTarget>;
export declare const webFiles: FilePlatform<Blob, WebTarget>;
export {};
