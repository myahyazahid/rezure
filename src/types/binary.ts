import type { OperationTag } from './activity'

export interface BinaryStatus {
  id: string
  name: string
  version: string
  installed: boolean
  /** Set for a Microsoft installer (`services::msi`): the license the user
   *  has to accept before Rezure may install it. Null for portable zips. */
  licenseUrl: string | null
}

/** `installing` is a Windows installer running — the stage that waits on the
 *  user's UAC prompt, with no byte count to show. */
export type InstallStage = 'downloading' | 'verifying' | 'extracting' | 'installing' | 'done'

export interface InstallProgress extends OperationTag {
  id: string
  stage: InstallStage
  downloadedBytes: number
  totalBytes: number | null
}

/** One SQL Server LocalDB release Rezure offers — mirrors
 *  `services::msi::LocalDbRelease`. */
export interface LocalDbRelease {
  /** The package id, for installing and switching. */
  id: string
  /** The marketing release, `2019`. */
  release: string
  /** The pinned installer's version, `15.0.2000.5`. */
  version: string
  installed: boolean
  /** Rezure's instance runs on this release. */
  active: boolean
}
