import { describe, expect, it } from 'vitest'

import { ApiError, type ProblemDetails } from './api'

describe('ApiError', () => {
  const problem: ProblemDetails = {
    type: 'about:blank',
    title: '参数错误',
    status: 422,
    detail: '名称不能为空',
    code: 'VALIDATION_ERROR',
  }

  it('优先使用 detail 并保留状态码、业务错误码和字段错误', () => {
    const errors = [{ field: 'name', message: '不能为空' }]
    const error = new ApiError({ ...problem, errors })

    expect(error).toBeInstanceOf(Error)
    expect(error.name).toBe('ApiError')
    expect(error.message).toBe(problem.detail)
    expect(error.status).toBe(problem.status)
    expect(error.code).toBe(problem.code)
    expect(error.details).toEqual(errors)
  })

  it('detail 为空时回退到 title，缺少 errors 时提供空数组', () => {
    const error = new ApiError({ ...problem, detail: '' })

    expect(error.message).toBe(problem.title)
    expect(error.details).toEqual([])
  })
})
