/** RFC 7807 Problem Details 响应体。 */
export interface ProblemDetails {
  /** 错误类型 URI */
  type: string
  /** 状态短语 */
  title: string
  /** HTTP 状态码 */
  status: number
  /** 错误描述 */
  detail: string
  /** 业务错误码 */
  code: string
  /** 字段级错误（422） */
  errors?: Array<{ field: string; message: string }>
}

/** 后端错误包装：保留状态码与业务错误码，便于 UI 精准提示。 */
export class ApiError extends Error {
  readonly status: number
  readonly code: string
  readonly details: Array<{ field: string; message: string }>

  constructor(problem: ProblemDetails) {
    super(problem.detail || problem.title)
    this.name = 'ApiError'
    this.status = problem.status
    this.code = problem.code
    this.details = problem.errors ?? []
  }
}
