/** One of the simple types, or the name of a class: a link, or a part if that class is one. */
export type PropertyType =
  | "int" | "bool" | "float" | "double" | "string" | "binary" | "date" | "objectId" | "uuid" | "decimal"
  | (string & {});

export interface Property {
  type: PropertyType;
  /** The primary key. Each class that is not a part has one. */
  key?: boolean;
  optional?: boolean;
  index?: boolean;
  /** An index for searches in the words of a text */
  fullText?: boolean;
  list?: boolean;
  set?: boolean;
  map?: boolean;
  /** The name of the property in an older version */
  was?: string;
}

export interface Schema {
  /** Make it higher with each change of the classes. */
  version?: number;
  classes: Record<string, { part?: boolean; properties: Record<string, PropertyType | Property> }>;
}

/** What an argument of a condition can be. */
export type Argument =
  | null | boolean | number | string | Date | Uint8Array
  | { int: number | string } | { double: number } | { binary: string } | { date: string } | { objectId: string } | { uuid: string } | { decimal: string };

interface From {
  /** The name of the class */
  from: string;
}

interface Condition extends From {
  /** Such as `"title CONTAINS $0"`. Without one, it finds all objects. */
  where?: string;
  arguments?: Argument[];
}

export interface RowsQuery extends Condition {
  /** Names of properties. A `-` before one starts with the largest. */
  sort?: string[];
  skip?: number;
  limit?: number;
  /** For `count`, the types must know that it is `true`: write the query where it is used, or with `as const`. */
  count?: never;
}
export interface RowQuery extends From {
  key: unknown;
}
export interface CountQuery extends Condition {
  count: true;
}
export type ValueQuery = Condition & ({ min: string } | { max: string } | { sum: string } | { average: string });
export type Query = RowsQuery | RowQuery | CountQuery | ValueQuery;

export type Row = Record<string, any>;
export type Answer<Q, R = Row> =
  Q extends { count: true } ? { count: number }
  : Q extends { key: unknown } ? { row: R | null }
  : Q extends { min: string } | { max: string } | { sum: string } | { average: string } ? { value: any }
  : { rows: R[]; /** There are more rows than `limit`. */ more: boolean };
export type Answers<Q extends readonly Query[]> = { -readonly [I in keyof Q]: Answer<Q[I]> };

export type Change =
  | { insert: string; value: Row }
  | { put: string; value: Row }
  | { update: string; value: Row }
  | { delete: string; key: unknown }
  | { deleteWhere: string; where: string; arguments?: Argument[] }
  | { expect: string; where: string; arguments?: Argument[]; count: number };

export class NmdbError extends Error {
  /** A name for programs, such as `"duplicateKey"`. */
  readonly kind: string;
  constructor(kind: string, message: string);
}

export interface Database {
  read<const Q extends Query>(query: Q): Promise<Answer<Q>>;
  /** Makes all changes, or none. Each gets `{ new }`, `{ deleted }` or `{}`. */
  write(...changes: Change[]): Promise<{ new?: boolean; deleted?: number }[]>;
  /** Calls `onAnswer` now and after each change of the answer. Returns a function that ends it. */
  live<const Q extends readonly Query[]>(queries: Q, onAnswer: (answers: Answers<Q>) => void, onError?: (error: Error) => void): () => void;
  live<const Q extends Query>(query: Q, onAnswer: (answer: Answer<Q>) => void, onError?: (error: Error) => void): () => void;
  /** The bytes of the file. */
  export(): Promise<Uint8Array>;
  close(): Promise<void>;
}

export function openDatabase(name: string, schema: Schema, options?: { inMemory?: boolean }): Promise<Database>;
/** Deletes a database that no tab has open. */
export function deleteDatabase(name: string): Promise<void>;
/** Makes a database of the bytes of a file. */
export function importDatabase(name: string, bytes: Uint8Array): Promise<void>;
