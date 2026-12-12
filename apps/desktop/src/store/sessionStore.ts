import { create } from "zustand";

import {
  type CairnIpcClient,
  type ConnectResponse,
  type DecodedArrowPage,
  type EnvironmentTag,
  type QueryResultMeta,
  type RelationalSchema,
  decodeArrowIpcBytes,
  isIpcError,
  tauriIpcClient,
} from "../ipc/client";

export const DEFAULT_PAGE_SIZE = 200;

export interface PendingConfirmation {
  sql: string;
  reason: string;
}

export interface SessionState {
  filePath: string;
  environment: EnvironmentTag;
  readOnly: boolean;
  connection: ConnectResponse | null;
  schema: RelationalSchema | null;
  sql: string;
  isConnecting: boolean;
  isExecuting: boolean;
  activeRequestId: string | null;
  resultMeta: QueryResultMeta | null;
  pageOffset: number;
  pageSize: number;
  pageData: DecodedArrowPage | null;
  pendingConfirmation: PendingConfirmation | null;
  errorMessage: string | null;

  setFilePath(filePath: string): void;
  setEnvironment(env: EnvironmentTag): void;
  setReadOnly(readOnly: boolean): void;
  setSql(sql: string): void;
  dismissConfirmation(): void;
  connect(): Promise<void>;
  disconnect(): Promise<void>;
  refreshSchema(): Promise<void>;
  executeQuery(confirmedDangerous?: boolean): Promise<void>;
  loadPage(offset: number): Promise<void>;
  cancelActiveQuery(): Promise<void>;
  closeResultSession(): Promise<void>;
}

function formatError(err: unknown): string {
  if (isIpcError(err)) {
    return `[${err.code}] ${err.message}`;
  }
  if (err instanceof Error) {
    return err.message;
  }
  return String(err);
}

export function createSessionStore(ipc: CairnIpcClient = tauriIpcClient) {
  return create<SessionState>((set, get) => ({
    filePath: ":memory:",
    environment: "development",
    readOnly: false,
    connection: null,
    schema: null,
    sql: "SELECT 1 AS id, 'cairn ready' AS status, 9007199254740993 AS big_int;",
    isConnecting: false,
    isExecuting: false,
    activeRequestId: null,
    resultMeta: null,
    pageOffset: 0,
    pageSize: DEFAULT_PAGE_SIZE,
    pageData: null,
    pendingConfirmation: null,
    errorMessage: null,

    setFilePath(filePath) {
      set({ filePath });
    },

    setEnvironment(environment) {
      set({ environment });
    },

    setReadOnly(readOnly) {
      set({ readOnly });
    },

    setSql(sql) {
      set({ sql });
    },

    dismissConfirmation() {
      set({ pendingConfirmation: null });
    },

    async connect() {
      const { filePath, environment, readOnly, connection } = get();
      if (connection) {
        await get().disconnect();
      }
      set({ isConnecting: true, errorMessage: null });
      try {
        const resp = await ipc.connectSqlite({
          filePath,
          environment,
          readOnly,
        });
        set({ connection: resp, isConnecting: false });
        await get().refreshSchema();
      } catch (err) {
        set({ isConnecting: false, errorMessage: formatError(err) });
      }
    },

    async disconnect() {
      const { connection } = get();
      await get().closeResultSession();
      if (connection) {
        try {
          await ipc.disconnectSource(connection.connectionId);
        } catch {
          // Best-effort cleanup on disconnect
        }
      }
      set({
        connection: null,
        schema: null,
        resultMeta: null,
        pageData: null,
        pageOffset: 0,
        pendingConfirmation: null,
      });
    },

    async refreshSchema() {
      const { connection } = get();
      if (!connection) {
        return;
      }
      try {
        const schema = await ipc.introspectSqlite(connection.connectionId);
        set({ schema });
      } catch (err) {
        set({ errorMessage: formatError(err) });
      }
    },

    async executeQuery(confirmedDangerous = false) {
      const { connection, sql, pageSize } = get();
      if (!connection) {
        set({ errorMessage: "Connect to a SQLite database before running a query." });
        return;
      }
      if (!sql.trim()) {
        return;
      }

      await get().closeResultSession();
      const requestId =
        typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
          ? crypto.randomUUID()
          : `${Date.now()}-${Math.random().toString(16).slice(2)}`;

      set({
        isExecuting: true,
        activeRequestId: requestId,
        errorMessage: null,
        pendingConfirmation: null,
      });

      try {
        const resp = await ipc.executeSql({
          connectionId: connection.connectionId,
          sql,
          confirmedDangerous,
          requestId,
        });

        set({
          resultMeta: resp.result,
          pageOffset: 0,
          isExecuting: false,
          activeRequestId: null,
        });

        if (resp.result.is_result_set && resp.result.session_id) {
          const bytes = await ipc.fetchArrowPage(resp.result.session_id, 0, pageSize);
          const decoded = decodeArrowIpcBytes(bytes);
          set({ pageData: decoded });
        } else {
          set({ pageData: null });
          await get().refreshSchema();
        }
      } catch (err) {
        if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
          set({
            isExecuting: false,
            activeRequestId: null,
            pendingConfirmation: { sql, reason: err.message },
          });
          return;
        }
        set({
          isExecuting: false,
          activeRequestId: null,
          errorMessage: formatError(err),
        });
      }
    },

    async loadPage(offset) {
      const { resultMeta, pageSize } = get();
      if (!resultMeta?.session_id) {
        return;
      }
      const clamped = Math.max(0, Math.min(offset, Math.max(0, resultMeta.total_rows - 1)));
      try {
        const bytes = await ipc.fetchArrowPage(resultMeta.session_id, clamped, pageSize);
        const decoded = decodeArrowIpcBytes(bytes);
        set({ pageOffset: clamped, pageData: decoded, errorMessage: null });
      } catch (err) {
        set({ errorMessage: formatError(err) });
      }
    },

    async cancelActiveQuery() {
      const { activeRequestId } = get();
      if (!activeRequestId) {
        return;
      }
      try {
        await ipc.cancelQuery(activeRequestId);
      } catch (err) {
        set({ errorMessage: formatError(err) });
      }
    },

    async closeResultSession() {
      const prevSession = get().resultMeta?.session_id;
      if (prevSession) {
        try {
          await ipc.closeResultSession(prevSession);
        } catch {
          // Best-effort cleanup
        }
      }
      set({ resultMeta: null, pageData: null, pageOffset: 0 });
    },
  }));
}

export const useSessionStore = createSessionStore();
